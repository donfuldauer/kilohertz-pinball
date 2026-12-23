//! Bundle virtual filesystem (`.pinbundle` zip or folder).
//!
//! Owner: Subphase 4.1.
//!
//! Paths are `/`-separated and relative to the bundle root. Every requested
//! path is normalised with [`normalize_path`], so
//! absolute paths and `..` are refused before anything is looked up. A folder
//! bundle additionally refuses any path whose canonical form (after resolving
//! symlinks) lies outside the canonical root.

use crate::AssetError;
use crate::zip::{ZipIndex, ZipLimits, normalize_path};
use std::path::{Path, PathBuf};

/// Directory recursion limit for folder listings.
const MAX_DEPTH: usize = 64;

/// The manifest whose position decides whether a wrapping folder is stripped.
const ROOT_MARKER: &str = "table.toml";

#[derive(Debug)]
enum Backend {
    Dir { root: PathBuf, max_file: u64 },
    Zip(ZipIndex),
}

/// A read-only view of a table bundle: a folder, or a zip archive held in memory.
#[derive(Debug)]
pub struct Vfs {
    backend: Backend,
}

fn has_archive_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("zip") || e.eq_ignore_ascii_case("pinbundle"))
}

/// OS metadata that never belongs to a bundle: ignored when deciding the
/// wrapper folder and never listed. The Windows names match in any ASCII case.
fn is_os_junk(path: &str) -> bool {
    path == "__MACOSX"
        || path.starts_with("__MACOSX/")
        || path.rsplit('/').next().is_some_and(|name| {
            name == ".DS_Store"
                || name.eq_ignore_ascii_case("Thumbs.db")
                || name.eq_ignore_ascii_case("desktop.ini")
        })
}

/// The wrapping folder to strip: `table.toml` is not at the root, every file
/// lives under one top-level folder `d`, and `d/table.toml` exists.
fn wrapper_folder<'a>(names: impl Iterator<Item = &'a str>) -> Option<String> {
    let mut names = names.filter(|n| !is_os_junk(n));
    let first = names.next()?;
    let (dir, _) = first.split_once('/')?;
    let mut has_marker = first == format!("{dir}/{ROOT_MARKER}");
    for name in names {
        match name.split_once('/') {
            Some((d, rest)) if d == dir => has_marker |= rest == ROOT_MARKER,
            _ => return None,
        }
    }
    has_marker.then(|| dir.to_owned())
}

impl Vfs {
    /// Opens a folder, or a file ending in `.zip` / `.pinbundle`, with the
    /// default [`ZipLimits`].
    pub fn open(path: &Path) -> Result<Vfs, AssetError> {
        Vfs::open_with_limits(path, ZipLimits::default())
    }

    /// Opens a folder or archive with explicit limits. For a folder, only
    /// `max_file` applies (checked on every read).
    pub fn open_with_limits(path: &Path, limits: ZipLimits) -> Result<Vfs, AssetError> {
        let meta = std::fs::metadata(path)?;
        if meta.is_dir() {
            return Vfs::open_dir(path, limits);
        }
        if !has_archive_extension(path) {
            return Err(AssetError::Io(format!(
                "{}: not a folder, .zip or .pinbundle",
                path.display()
            )));
        }
        // R11: a FIFO, device or socket named `x.zip` must never be opened (a
        // FIFO open blocks). `metadata` followed symlinks, so a link to a
        // regular archive still passes. A narrow type-change race after this
        // check is accepted.
        if !meta.is_file() {
            return Err(AssetError::Io(format!(
                "{}: not a regular file",
                path.display()
            )));
        }
        // An archive larger than its uncompressed cap (plus headers) is pointless.
        if meta.len() > crate::zip::archive_cap(&limits) {
            return Err(AssetError::TotalTooLarge(meta.len()));
        }
        // Bounded read through one handle: a file that grows after the
        // metadata check is still refused at the cap.
        let cap = crate::zip::archive_cap(&limits);
        let bytes = read_bounded(std::fs::File::open(path)?, cap, meta.len())?
            .map_err(AssetError::TotalTooLarge)?;
        Vfs::from_zip_bytes(bytes, limits)
    }

    /// Validates an in-memory archive. Nothing is decompressed until
    /// [`read`](Self::read). The archive-size cap of [`open`](Self::open)
    /// applies here too (`TotalTooLarge`).
    pub fn from_zip_bytes(bytes: Vec<u8>, limits: ZipLimits) -> Result<Vfs, AssetError> {
        let mut index = ZipIndex::new(bytes, limits)?;
        index.retain(|name| !is_os_junk(name));
        if !index.contains(ROOT_MARKER)
            && let Some(dir) = wrapper_folder(index.names())
        {
            index.strip_prefix(&dir);
            // `__MACOSX/` counts only at the root, which has just moved.
            index.retain(|name| !is_os_junk(name));
        }
        Ok(Vfs {
            backend: Backend::Zip(index),
        })
    }

    fn open_dir(path: &Path, limits: ZipLimits) -> Result<Vfs, AssetError> {
        let mut root = std::fs::canonicalize(path)?;
        if !root.join(ROOT_MARKER).is_file() {
            // A single top-level folder wrapping everything (OS junk ignored).
            let mut children = std::fs::read_dir(&root)?.filter(|c| {
                c.as_ref().map_or(true, |c| {
                    c.file_name().to_str().is_none_or(|n| !is_os_junk(n))
                })
            });
            if let (Some(Ok(only)), None) = (children.next(), children.next()) {
                let candidate = only.path();
                // file_type() does not follow symlinks: a symlinked wrapper is refused.
                if only.file_type().is_ok_and(|t| t.is_dir())
                    && candidate.join(ROOT_MARKER).is_file()
                {
                    root = std::fs::canonicalize(candidate)?;
                }
            }
        }
        Ok(Vfs {
            backend: Backend::Dir {
                root,
                max_file: limits.max_file,
            },
        })
    }

    /// Resolves a folder path, refusing anything outside the root, OS junk,
    /// and any path that goes through a symlinked directory (such paths are
    /// not listed either, so `read` and `list` agree).
    fn resolve_dir(root: &Path, path: &str, original: &str) -> Result<PathBuf, AssetError> {
        if is_os_junk(path) {
            return Err(AssetError::NotFound(original.to_owned()));
        }
        let mut full = root.to_path_buf();
        full.extend(path.split('/'));
        let canonical = match std::fs::canonicalize(&full) {
            Ok(c) => c,
            // `NotADirectory`: the path continues below a regular file.
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                return Err(AssetError::NotFound(original.to_owned()));
            }
            Err(e) => return Err(e.into()),
        };
        if !canonical.starts_with(root) {
            return Err(AssetError::PathTraversal(original.to_owned()));
        }
        // Inside the root, but through a symlinked folder: not listed, so refused.
        let mut prefix = root.to_path_buf();
        let parts: Vec<&str> = path.split('/').collect();
        for part in &parts[..parts.len() - 1] {
            prefix.push(part);
            if std::fs::symlink_metadata(&prefix).is_ok_and(|m| m.file_type().is_symlink()) {
                return Err(AssetError::Symlink(original.to_owned()));
            }
        }
        Ok(canonical)
    }

    /// Reads a whole file. `path` is `/`-separated and relative to the root.
    pub fn read(&self, path: &str) -> Result<Vec<u8>, AssetError> {
        let norm = normalize_path(path)?;
        if norm.is_empty() {
            return Err(AssetError::NotFound(path.to_owned()));
        }
        match &self.backend {
            Backend::Zip(index) => index.read(&norm).map_err(|e| match e {
                AssetError::NotFound(_) => AssetError::NotFound(path.to_owned()),
                other => other,
            }),
            Backend::Dir { root, max_file } => {
                let full = Vfs::resolve_dir(root, &norm, path)?;
                let meta = std::fs::metadata(&full)?;
                if !meta.is_file() {
                    return Err(AssetError::NotFound(path.to_owned()));
                }
                if meta.len() > *max_file {
                    return Err(AssetError::TooLarge {
                        path: norm,
                        size: meta.len(),
                    });
                }
                // One handle, read to at most `max_file` + 1 bytes: a file
                // that grew since the metadata check is still refused.
                let file = std::fs::File::open(&full)?;
                read_bounded(file, *max_file, meta.len())?
                    .map_err(|size| AssetError::TooLarge { path: norm, size })
            }
        }
    }

    /// Size in bytes of a file (the declared uncompressed size in an
    /// archive), without reading it. Same path rules and errors as
    /// [`read`](Self::read), except that the `max_file` cap is not applied.
    pub fn file_size(&self, path: &str) -> Result<u64, AssetError> {
        let norm = normalize_path(path)?;
        if norm.is_empty() {
            return Err(AssetError::NotFound(path.to_owned()));
        }
        match &self.backend {
            Backend::Zip(index) => index
                .size(&norm)
                .ok_or_else(|| AssetError::NotFound(path.to_owned())),
            Backend::Dir { root, .. } => {
                let full = Vfs::resolve_dir(root, &norm, path)?;
                let meta = std::fs::metadata(&full)?;
                if !meta.is_file() {
                    return Err(AssetError::NotFound(path.to_owned()));
                }
                Ok(meta.len())
            }
        }
    }

    /// Reads at most the first `max` bytes of a file (all of it when it is
    /// shorter); only those bytes are read or decompressed. Same path rules
    /// and errors as [`read`](Self::read); the `max_file` cap applies to the
    /// bytes read.
    pub fn read_prefix(&self, path: &str, max: u64) -> Result<Vec<u8>, AssetError> {
        let norm = normalize_path(path)?;
        if norm.is_empty() {
            return Err(AssetError::NotFound(path.to_owned()));
        }
        match &self.backend {
            Backend::Zip(index) => index.read_prefix(&norm, max).map_err(|e| match e {
                AssetError::NotFound(_) => AssetError::NotFound(path.to_owned()),
                other => other,
            }),
            Backend::Dir { root, max_file } => {
                use std::io::Read as _;
                let full = Vfs::resolve_dir(root, &norm, path)?;
                let meta = std::fs::metadata(&full)?;
                if !meta.is_file() {
                    return Err(AssetError::NotFound(path.to_owned()));
                }
                let want = meta.len().min(max);
                if want > *max_file {
                    return Err(AssetError::TooLarge {
                        path: norm,
                        size: meta.len(),
                    });
                }
                let file = std::fs::File::open(&full)?;
                let mut out = Vec::with_capacity(usize::try_from(want).unwrap_or(0));
                file.take(want).read_to_end(&mut out)?;
                Ok(out)
            }
        }
    }

    /// True when `path` names a readable file inside the bundle.
    pub fn exists(&self, path: &str) -> bool {
        let Ok(norm) = normalize_path(path) else {
            return false;
        };
        if norm.is_empty() {
            return false;
        }
        match &self.backend {
            Backend::Zip(index) => index.contains(&norm),
            Backend::Dir { root, .. } => {
                Vfs::resolve_dir(root, &norm, path).is_ok_and(|p| p.is_file())
            }
        }
    }

    /// Every file in the bundle, sorted, `/`-separated, without directories.
    /// OS metadata (`.DS_Store`, `__MACOSX/`, and `Thumbs.db` and
    /// `desktop.ini` in any ASCII case) is never listed. In a folder bundle,
    /// symlinks are listed only when they resolve to a file inside the root;
    /// symlinked folders are not descended into, and [`read`](Self::read)
    /// refuses paths through them.
    pub fn list(&self) -> Vec<String> {
        match &self.backend {
            Backend::Zip(index) => index.names().map(str::to_owned).collect(),
            Backend::Dir { root, .. } => {
                let mut out = Vec::new();
                walk(root, root, "", 0, &mut out);
                out.sort();
                out
            }
        }
    }
}

/// Reads `file` to its end, but never more than `cap` + 1 bytes: `Ok(Err(n))`
/// (`n` > `cap`, a lower bound of the size) when it holds more than `cap`.
/// `hint` (the expected size) only sizes the first allocation.
fn read_bounded(file: std::fs::File, cap: u64, hint: u64) -> std::io::Result<Result<Vec<u8>, u64>> {
    use std::io::Read as _;
    let mut out = Vec::with_capacity(usize::try_from(hint.min(cap)).unwrap_or(0));
    file.take(cap.saturating_add(1)).read_to_end(&mut out)?;
    let n = out.len() as u64;
    Ok(if n > cap { Err(n) } else { Ok(out) })
}

fn walk(root: &Path, dir: &Path, prefix: &str, depth: usize, out: &mut Vec<String>) {
    if depth > MAX_DEPTH {
        return;
    }
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in read.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue; // not addressable by a UTF-8 path
        };
        let rel = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        if is_os_junk(&rel) {
            continue;
        }
        // Only names `read`/`exists` accept unchanged are listed (4.3 fix
        // round 1, O1): e.g. `a:` (a drive letter) or `x\\y` are not.
        if normalize_path(&rel).ok().as_deref() != Some(rel.as_str()) {
            continue;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            walk(root, &entry.path(), &rel, depth + 1, out);
        } else if kind.is_file()
            || (kind.is_symlink()
                && std::fs::canonicalize(entry.path())
                    .is_ok_and(|target| target.starts_with(root) && target.is_file()))
        {
            out.push(rel);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 4.3 fix round 1, O1: `list` names only what `exists` and `read` find.
    ///
    /// The names `list` must skip (`a:`, `x\\y`) and `sub/b:c` cannot be
    /// created on Windows (os error 3), so they are written on unix only; the
    /// portable files (nested directories, spaces, dots) and the
    /// list == exists == read assertions run everywhere (Wave 4 gate fix).
    #[test]
    fn listed_names_exist() {
        let dir = std::env::temp_dir().join(format!("pin_assets_o1_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub").join("deep dir")).unwrap();
        let portable = [
            "table.toml",
            "sub/ok",
            "sub/deep dir/name.v2.txt",
            ".dotfile",
        ];
        #[cfg(unix)]
        let skipped_or_odd = ["a:", "x\\y", "sub/b:c"];
        #[cfg(not(unix))]
        let skipped_or_odd: [&str; 0] = [];
        for name in portable.iter().chain(&skipped_or_odd) {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let vfs = Vfs::open(&dir).unwrap();
        let listed = vfs.list();
        let mut expected = vec![
            ".dotfile",
            "sub/deep dir/name.v2.txt",
            "sub/ok",
            "table.toml",
        ];
        if cfg!(unix) {
            // `a:` (drive letter) and `x\\y` (backslash) are not listed;
            // `sub/b:c` is, and resolves unchanged.
            expected.push("sub/b:c");
        }
        expected.sort_unstable();
        assert_eq!(listed, expected);
        for name in &listed {
            assert!(vfs.exists(name), "{name}");
            assert_eq!(vfs.read(name).unwrap(), b"x");
            // Equivalent spellings normalise to the listed name everywhere.
            let backslashed = name.replace('/', "\\");
            let dotted = format!("./{name}");
            for alias in [backslashed.as_str(), dotted.as_str()] {
                assert!(vfs.exists(alias), "{alias}");
                assert_eq!(vfs.read(alias).unwrap(), b"x", "{alias}");
            }
        }
        // Names `list` would skip are rejected by `exists` on every OS.
        for bad in ["a:", "C:/table.toml", "../table.toml", "/table.toml"] {
            assert!(!vfs.exists(bad), "{bad}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn wrapper_detection() {
        let names = ["pkg/table.toml", "pkg/a.lua"];
        assert_eq!(wrapper_folder(names.into_iter()), Some("pkg".to_owned()));
        let names = ["pkg/a.lua", "pkg/table.toml"];
        assert_eq!(wrapper_folder(names.into_iter()), Some("pkg".to_owned()));
        let names = ["pkg/table.toml", "other/a.lua"];
        assert_eq!(wrapper_folder(names.into_iter()), None);
        let names = ["pkg/table.toml", "x.lua"];
        assert_eq!(wrapper_folder(names.into_iter()), None);
        let names = ["pkg/sub/table.toml"];
        assert_eq!(wrapper_folder(names.into_iter()), None);
        assert_eq!(wrapper_folder(core::iter::empty()), None);
        assert_eq!(wrapper_folder(["a.lua"].into_iter()), None);
        let names = [
            ".DS_Store",
            "__MACOSX/pkg/._table.toml",
            "pkg/table.toml",
            "Thumbs.db",
        ];
        assert_eq!(wrapper_folder(names.into_iter()), Some("pkg".to_owned()));
        assert!(is_os_junk("a/desktop.ini") && is_os_junk("__MACOSX"));
        assert!(!is_os_junk("a/b.png") && !is_os_junk("__MACOSXY/a"));
    }

    /// CodeRabbit PR 4: a read never takes more than the cap plus one byte,
    /// whatever the metadata said beforehand (the file may have grown).
    #[test]
    fn reads_are_bounded_by_the_cap() {
        let dir = std::env::temp_dir().join(format!("pin_assets_bounded_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("grown.bin");
        std::fs::write(&f, vec![7u8; 4096]).unwrap();
        let open = || std::fs::File::open(&f).unwrap();
        // A stale size hint (the file "grew" from 10 bytes) does not matter.
        assert_eq!(read_bounded(open(), 100, 10).unwrap(), Err(101));
        assert_eq!(read_bounded(open(), 4095, 10).unwrap(), Err(4096));
        assert_eq!(read_bounded(open(), 4096, 10).unwrap().unwrap().len(), 4096);
        assert_eq!(
            read_bounded(open(), u64::MAX, 4096).unwrap().unwrap().len(),
            4096
        );
        std::fs::write(dir.join(ROOT_MARKER), b"x").unwrap();
        let limits = ZipLimits {
            max_file: 1000,
            ..ZipLimits::default()
        };
        let vfs = Vfs::open_with_limits(&dir, limits).unwrap();
        assert!(matches!(
            vfs.read("grown.bin"),
            Err(AssetError::TooLarge { size: 4096, .. })
        ));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn extension_check() {
        assert!(has_archive_extension(Path::new("x.ZIP")));
        assert!(has_archive_extension(Path::new("x.pinbundle")));
        assert!(!has_archive_extension(Path::new("x.toml")));
        assert!(!has_archive_extension(Path::new("x")));
    }
}
