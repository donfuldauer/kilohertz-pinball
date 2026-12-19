//! A POSIX `sh` for the tests that run the tables' `build.sh` scripts.
//!
//! On Unix it is `sh` from `PATH`. Windows has no `sh` of its own; the
//! repository's scripts run under Git for Windows' shell, so the tests use
//! that one: `sh.exe` on `PATH` (a Git Bash session), else the `usr/bin/sh.exe`
//! of the Git installation that owns `git.exe` on `PATH`, else the default
//! install locations. Its `usr/bin` (`cp`, `mkdir`, `dirname`) is put first on
//! the child's `PATH`. No shell found is a test failure with a clear message,
//! never a skip.

#![allow(dead_code)]

use std::process::Command;

/// A command running `sh`.
#[cfg(unix)]
pub fn sh() -> Command {
    Command::new("sh")
}

/// A command running Git for Windows' `sh`, with its tools first on `PATH`.
#[cfg(windows)]
pub fn sh() -> Command {
    let sh = git_sh().unwrap_or_else(|| {
        panic!(
            "no POSIX sh found: install Git for Windows (its usr/bin/sh.exe runs the \
             tables' build.sh), or put its sh.exe on PATH"
        )
    });
    let bin = sh.parent().expect("sh.exe has a directory").to_path_buf();
    let mut path = vec![bin];
    if let Some(p) = std::env::var_os("PATH") {
        path.extend(std::env::split_paths(&p));
    }
    let mut cmd = Command::new(&sh);
    cmd.env("PATH", std::env::join_paths(path).expect("PATH entries"));
    cmd
}

/// Where Git for Windows' `sh.exe` is, if installed.
#[cfg(windows)]
pub fn git_sh() -> Option<std::path::PathBuf> {
    use std::path::{Path, PathBuf};
    let on_path = |name: &str| -> Option<PathBuf> {
        std::env::split_paths(&std::env::var_os("PATH")?)
            .map(|d| d.join(name))
            .find(|p| p.is_file())
    };
    // `<git>/usr/bin/sh.exe` under any ancestor of `start`.
    let under = |start: &Path| -> Option<PathBuf> {
        start
            .ancestors()
            .map(|a| a.join("usr").join("bin").join("sh.exe"))
            .find(|p| p.is_file())
    };
    if let Some(sh) = on_path("sh.exe") {
        // Prefer the real shell under usr/bin over Git's `bin/sh.exe` launcher.
        return Some(under(&sh).unwrap_or(sh));
    }
    if let Some(sh) = on_path("git.exe").and_then(|g| under(&g)) {
        return Some(sh);
    }
    [
        "ProgramW6432",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "LOCALAPPDATA",
    ]
    .into_iter()
    .filter_map(std::env::var_os)
    .flat_map(|base| {
        let base = PathBuf::from(base);
        [base.join("Git"), base.join("Programs").join("Git")]
    })
    .map(|git| git.join("usr").join("bin").join("sh.exe"))
    .find(|p| p.is_file())
}
