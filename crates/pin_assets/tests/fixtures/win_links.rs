//! Links on Windows for the tests that plant symlinks in untrusted folders.
//!
//! Directory junctions need no privilege, so a folder link is always made as
//! a junction ([`junction`]): it is also the link any user can plant. A
//! symbolic link (file or directory) needs `SeCreateSymbolicLinkPrivilege`
//! (Developer Mode or an elevated process). Without it [`symlink_file`] and
//! [`symlink_dir`] print `SKIP: ...` and return `false`, so the caller leaves
//! out only the cases that need one; with `PIN_REQUIRE_SYMLINKS` set
//! (non-empty, not `0`) the missing privilege is a failure instead.
#![allow(dead_code)]

use std::path::Path;

/// Set (non-empty, not `0`) to make a missing symlink privilege a failure.
pub const REQUIRE_SYMLINKS_ENV: &str = "PIN_REQUIRE_SYMLINKS";

/// `ERROR_PRIVILEGE_NOT_HELD`.
const ERROR_PRIVILEGE_NOT_HELD: i32 = 1314;

/// Makes `link` a directory junction to `target` (an absolute path; it need
/// not exist). Panics if it cannot be made.
pub fn junction(target: &Path, link: &Path) {
    assert!(target.is_absolute(), "a junction target is absolute");
    // `..` folded lexically (a junction stores the target as given) and `/`
    // turned into `\` (cmd reads `/x` as a switch).
    let target = std::path::absolute(target).expect("absolute junction target");
    let link_arg = std::path::absolute(link).expect("absolute junction path");
    let out = std::process::Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(&link_arg)
        .arg(&target)
        .output()
        .expect("run cmd /C mklink /J");
    assert!(
        out.status.success() && std::fs::symlink_metadata(link).is_ok(),
        "mklink /J {} {}: {}{}",
        link.display(),
        target.display(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn required() -> bool {
    std::env::var(REQUIRE_SYMLINKS_ENV).is_ok_and(|v| !v.is_empty() && v != "0")
}

fn made(r: std::io::Result<()>, what: &str, link: &Path) -> bool {
    match r {
        Ok(()) => true,
        Err(e) if e.raw_os_error() == Some(ERROR_PRIVILEGE_NOT_HELD) => {
            assert!(
                !required(),
                "{REQUIRE_SYMLINKS_ENV} is set but this process may not create symbolic links \
                 (SeCreateSymbolicLinkPrivilege: enable Developer Mode or run elevated): {what} {}",
                link.display()
            );
            println!(
                "SKIP: no SeCreateSymbolicLinkPrivilege (Developer Mode or elevation); the {what} \
                 case {} is not checked (set {REQUIRE_SYMLINKS_ENV}=1 to fail instead)",
                link.display()
            );
            false
        }
        Err(e) => panic!("{what} {}: {e}", link.display()),
    }
}

/// A file symlink `link` → `target` (relative targets stay relative);
/// `false` (after `SKIP:`) when the privilege is missing and not required.
pub fn symlink_file(target: impl AsRef<Path>, link: &Path) -> bool {
    made(
        std::os::windows::fs::symlink_file(target, link),
        "file symlink",
        link,
    )
}

/// A directory symlink `link` → `target`; `false` (after `SKIP:`) when the
/// privilege is missing and not required.
pub fn symlink_dir(target: impl AsRef<Path>, link: &Path) -> bool {
    made(
        std::os::windows::fs::symlink_dir(target, link),
        "directory symlink",
        link,
    )
}
