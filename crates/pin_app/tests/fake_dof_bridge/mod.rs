//! Windows stand-in bridges for the DOF launcher tests.
//!
//! The Unix tests fake the bridge with `/bin/sh` scripts. Windows cannot
//! execute a script as a process image, and the launcher's Windows path
//! (`CreateProcessW` with `CREATE_NO_WINDOW`, a stdin pipe, `TerminateProcess`)
//! is only exercised faithfully by a real executable. So the tests compile
//! `bridge.rs` with the toolchain's `rustc` once (cached next to the test
//! binaries, keyed by the source text) and copy it, with a plan file saying
//! what it does, into each test's private directory.

#![allow(dead_code)]

use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

const SOURCE: &str = include_str!("bridge.rs");

fn rustc() -> PathBuf {
    if let Some(r) = std::env::var_os("RUSTC") {
        return PathBuf::from(r);
    }
    // `cargo` and `rustc` are installed side by side (rustup proxies or a
    // toolchain's bin directory).
    let beside = Path::new(env!("CARGO")).with_file_name("rustc.exe");
    if beside.is_file() {
        return beside;
    }
    PathBuf::from("rustc")
}

/// The compiled stand-in (built on first use).
pub fn build() -> PathBuf {
    static EXE: OnceLock<PathBuf> = OnceLock::new();
    EXE.get_or_init(|| {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        SOURCE.hash(&mut h);
        let key = h.finish();
        // `target/<profile>/deps/<test>.exe` → `target/<profile>/fake_dof_bridge`.
        let test_exe = std::env::current_exe().expect("test binary path");
        let cache = test_exe
            .parent()
            .and_then(Path::parent)
            .expect("target profile dir")
            .join("fake_dof_bridge");
        std::fs::create_dir_all(&cache).expect("create the stand-in cache dir");
        let exe = cache.join(format!("kp-fake-dof-bridge-{key:016x}.exe"));
        if exe.is_file() {
            return exe;
        }
        // Built in a directory of its own, then renamed into place: test
        // processes running in parallel never see a half-written binary.
        let work = cache.join(format!(
            "build-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&work).expect("create the build dir");
        let built = work.join("bridge.exe");
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_dof_bridge/bridge.rs");
        let out = Command::new(rustc())
            .args(["--edition", "2021", "-C", "debuginfo=0", "--crate-name"])
            .arg("kp_fake_dof_bridge")
            .arg("-o")
            .arg(&built)
            .arg(&src)
            .output()
            .expect("run rustc to build the stand-in bridge");
        assert!(
            out.status.success(),
            "building the stand-in bridge failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        if std::fs::rename(&built, &exe).is_err() {
            assert!(exe.is_file(), "the stand-in bridge could not be installed");
        }
        let _ = std::fs::remove_dir_all(&work);
        exe
    })
    .clone()
}

/// Installs the stand-in as `dir/<name>.exe` with `plan` (see `bridge.rs`)
/// and returns its path.
pub fn install(dir: &Path, name: &str, plan: &str) -> PathBuf {
    let exe = dir.join(format!("{name}.exe"));
    std::fs::copy(build(), &exe).expect("copy the stand-in bridge");
    std::fs::write(exe.with_extension("plan"), plan).expect("write the plan");
    exe
}

/// Waits (bounded, 60 s) until the stand-in has created `path`, its sign of
/// having started. A fresh copy of an executable can take seconds to start
/// on a loaded machine (it is scanned first); a test that asserts a clean
/// stop waits for this first, so that the stop is not a kill of a process
/// still starting after the launcher's grace period. A liveness wait, not a
/// timing assertion.
pub fn wait_for(path: &Path) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !path.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the stand-in bridge never created {}",
            path.display()
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Whether process `pid` is still running (Windows has no zombies: a process
/// that exited reports an exit code, one that is gone cannot be opened).
pub fn alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    /// `STILL_ACTIVE`: the exit code of a running process.
    const STILL_ACTIVE: u32 = 259;
    // SAFETY: plain Win32 calls; the handle is closed before returning.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(h, &mut code);
        CloseHandle(h);
        ok != 0 && code == STILL_ACTIVE
    }
}

/// Kills process `pid` (the `kill -9` of the Unix tests); exit code 1.
pub fn kill(pid: u32) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
    // SAFETY: plain Win32 calls; the handle is closed before returning.
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if !h.is_null() {
            TerminateProcess(h, 1);
            CloseHandle(h);
        }
    }
}
