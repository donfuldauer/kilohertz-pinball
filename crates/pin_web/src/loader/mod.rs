//! Player and included bundles on the web (SPEC §3.5 web additions,
//! REQ-WEB-007, R11).
//!
//! The page checks `File.size` against [`MAX_FILE_SIZE`] with
//! [`check_file_size`] before it copies a single byte into linear memory;
//! [`load_bundle`] checks the length again, opens the bytes with
//! `Vfs::from_zip_bytes` under [`WEB_ZIP_LIMITS`] and loads the table. There
//! are no folder bundles on the web and nothing from a player bundle is
//! stored. A zip failure's text is exactly the native `AssetError` text.
//! A rejected bundle leaves nothing behind: every value built before the
//! error is dropped on return, so the engine stays usable.
#![forbid(unsafe_code)]

use core::fmt;
use pin_assets::{AssetError, Vfs, ZipLimits};
use pin_sim::{SimConfig, SimError};
use std::fmt::Write as _;

use crate::engine::Engine;

/// Largest bundle file the web engine accepts, bytes (32 MiB, SPEC §3.5).
pub const MAX_FILE_SIZE: u64 = 32 << 20;

/// The web zip limits (SPEC §3.5, D25 amended): 64 MiB uncompressed in
/// all, 32 MiB per file, compression ratio 100, 10 000 entries.
pub const WEB_ZIP_LIMITS: ZipLimits = ZipLimits {
    max_total_uncompressed: 64 << 20,
    max_file: 32 << 20,
    max_ratio: 100,
    max_entries: 10_000,
};

/// Why a bundle could not be loaded on the web.
#[derive(Clone, Debug, PartialEq)]
pub enum LoadError {
    /// The file is larger than [`MAX_FILE_SIZE`]; refused before any copy.
    FileTooLarge {
        /// The file's size, bytes.
        size: u64,
    },
    /// The archive was refused by `Vfs::from_zip_bytes` (Display is the
    /// native `AssetError` text, unchanged).
    Zip(AssetError),
    /// The table did not load (the native `SimError` text).
    Sim(SimError),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::FileTooLarge { size } => write!(
                f,
                "bundle file is too large ({size} bytes; the web limit is {MAX_FILE_SIZE} bytes)"
            ),
            LoadError::Zip(e) => write!(f, "{e}"),
            LoadError::Sim(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for LoadError {}

impl From<AssetError> for LoadError {
    fn from(e: AssetError) -> Self {
        LoadError::Zip(e)
    }
}

impl From<SimError> for LoadError {
    fn from(e: SimError) -> Self {
        LoadError::Sim(e)
    }
}

/// Checks a bundle file's size before anything is copied (REQ-WEB-007):
/// at most [`MAX_FILE_SIZE`] bytes (exactly 32 MiB is accepted).
///
/// # Errors
/// [`LoadError::FileTooLarge`] above the limit.
pub fn check_file_size(size: u64) -> Result<(), LoadError> {
    if size > MAX_FILE_SIZE {
        Err(LoadError::FileTooLarge { size })
    } else {
        Ok(())
    }
}

/// Opens bundle bytes as a [`Vfs`] under [`WEB_ZIP_LIMITS`], after the
/// [`check_file_size`] check.
///
/// # Errors
/// [`LoadError::FileTooLarge`] and [`LoadError::Zip`].
pub fn open_zip(bytes: Vec<u8>) -> Result<Vfs, LoadError> {
    check_file_size(bytes.len() as u64)?;
    Ok(Vfs::from_zip_bytes(bytes, WEB_ZIP_LIMITS)?)
}

/// Loads a bundle (zip bytes) with [`SimConfig::default`] (seed
/// [`pin_sim::DEFAULT_SEED`], the engine script limits). See
/// [`load_bundle_with`].
///
/// # Errors
/// As [`load_bundle_with`].
pub fn load_bundle(bytes: Vec<u8>) -> Result<Engine, LoadError> {
    load_bundle_with(bytes, SimConfig::default())
}

/// Loads a bundle (zip bytes) with `cfg`: the size check, the web zip
/// limits, then `Simulation::load_from_vfs_with_script` with the rules
/// backend chosen from `script_entry` ([`crate::engine::RulesBackend`]).
///
/// # Errors
/// [`LoadError::FileTooLarge`], [`LoadError::Zip`], or [`LoadError::Sim`]
/// for a table that does not validate, build or whose rules do not load.
pub fn load_bundle_with(bytes: Vec<u8>, cfg: SimConfig) -> Result<Engine, LoadError> {
    let vfs = open_zip(bytes)?;
    Engine::from_vfs(&vfs, cfg).map_err(LoadError::Sim)
}

/// The hostile-zip check of the web engine (REQ-WEB-007): opens `bytes`
/// under [`WEB_ZIP_LIMITS`] and reads every listed file in list order.
/// Returns one line: `ok <files>` when everything opens and reads,
/// `ERR <text>` when the archive is refused (the native `AssetError` text),
/// or `ERR <path>: <text>` for the first file whose read is refused.
#[must_use]
pub fn zip_check(bytes: &[u8]) -> String {
    let mut out = String::new();
    match open_zip(bytes.to_vec()) {
        Err(e) => {
            let _ = write!(out, "ERR {e}");
        }
        Ok(vfs) => {
            let list = vfs.list();
            for p in &list {
                if let Err(e) = vfs.read(p) {
                    let _ = write!(out, "ERR {p}: {e}");
                    return out;
                }
            }
            let _ = write!(out, "ok {}", list.len());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SPEC §3.5 web additions: the limits are exactly 64 MiB / 32 MiB /
    /// 100 / 10 000.
    #[test]
    fn web_zip_limits_values_spec_3_5_req_web_007() {
        assert_eq!(WEB_ZIP_LIMITS.max_total_uncompressed, 67_108_864);
        assert_eq!(WEB_ZIP_LIMITS.max_file, 33_554_432);
        assert_eq!(WEB_ZIP_LIMITS.max_ratio, 100);
        assert_eq!(WEB_ZIP_LIMITS.max_entries, 10_000);
        assert_eq!(MAX_FILE_SIZE, 33_554_432);
    }

    /// REQ-WEB-007: exactly 32 MiB is accepted, one byte more and
    /// `u64::MAX` are refused with the size in the text.
    #[test]
    fn check_file_size_edges_req_web_007() {
        assert_eq!(check_file_size(0), Ok(()));
        assert_eq!(check_file_size(32 << 20), Ok(()));
        let e = check_file_size((32 << 20) + 1).unwrap_err();
        assert_eq!(e, LoadError::FileTooLarge { size: 33_554_433 });
        assert!(e.to_string().contains("33554433"), "{e}");
        assert!(check_file_size(u64::MAX).is_err());
    }

    /// REQ-WEB-007: the zip text is the native `AssetError` Display.
    #[test]
    fn zip_errors_carry_the_native_text_req_web_007() {
        let native = Vfs::from_zip_bytes(b"not a zip".to_vec(), WEB_ZIP_LIMITS).unwrap_err();
        let e = open_zip(b"not a zip".to_vec()).unwrap_err();
        assert_eq!(e.to_string(), native.to_string());
        assert_eq!(zip_check(b"not a zip"), format!("ERR {native}"));
        assert!(matches!(e, LoadError::Zip(_)));
        let s = LoadError::from(SimError::BallArenaFull);
        assert_eq!(s.to_string(), SimError::BallArenaFull.to_string());
    }
}
