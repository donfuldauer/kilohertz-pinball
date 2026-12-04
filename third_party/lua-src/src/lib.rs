use std::env;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

/// Represents the version of Lua to build.
#[derive(Debug, PartialEq, Eq)]
pub enum Version {
    Lua51,
    Lua52,
    Lua53,
    Lua54,
    Lua55,
}
pub use self::Version::*;

/// Represents the configuration for building Lua artifacts.
pub struct Build {
    out_dir: Option<PathBuf>,
    target: Option<String>,
    host: Option<String>,
    opt_level: Option<String>,
    debug: Option<bool>,
}

/// Represents the artifacts produced by the build process.
#[derive(Clone, Debug)]
pub struct Artifacts {
    include_dir: PathBuf,
    lib_dir: PathBuf,
    lua_lib: String,
    libs: Vec<String>,
    // KHZ 29: extra native library search directories (the wasi-libc sysroot's
    // lib directory on wasm32-unknown-unknown; empty on every other target).
    extra_search: Vec<PathBuf>,
}

impl Default for Build {
    fn default() -> Build {
        Build {
            out_dir: env::var_os("OUT_DIR").map(PathBuf::from),
            target: env::var("TARGET").ok(),
            host: None,
            opt_level: None,
            debug: None,
        }
    }
}

impl Build {
    /// Creates a new `Build` instance with default settings.
    pub fn new() -> Build {
        Build::default()
    }

    /// Sets the output directory for the build artifacts.
    ///
    /// This is required if called outside of a build script.
    pub fn out_dir<P: AsRef<Path>>(&mut self, path: P) -> &mut Build {
        self.out_dir = Some(path.as_ref().to_path_buf());
        self
    }

    /// Sets the target architecture for the build.
    ///
    /// This is required if called outside of a build script.
    pub fn target(&mut self, target: &str) -> &mut Build {
        self.target = Some(target.to_string());
        self
    }

    /// Sets the host architecture for the build.
    ///
    /// This is optional and will default to the environment variable `HOST` if not set.
    /// If called outside of a build script, it will default to the target architecture.
    pub fn host(&mut self, host: &str) -> &mut Build {
        self.host = Some(host.to_string());
        self
    }

    /// Sets the optimization level for the build.
    ///
    /// This is optional and will default to the environment variable `OPT_LEVEL` if not set.
    /// If called outside of a build script, it will default to `0` in debug mode and `2` otherwise.
    pub fn opt_level(&mut self, opt_level: &str) -> &mut Build {
        self.opt_level = Some(opt_level.to_string());
        self
    }

    /// Sets whether to build in debug mode.
    ///
    /// This is optional and will default to the value of `cfg!(debug_assertions)`.
    /// If set to `true`, it also enables Lua API checks.
    pub fn debug(&mut self, debug: bool) -> &mut Build {
        self.debug = Some(debug);
        self
    }

    /// Builds the Lua artifacts for the specified version.
    pub fn build(&self, version: Version) -> Artifacts {
        match self.try_build(version) {
            Ok(artifacts) => artifacts,
            Err(err) => panic!("{err}"),
        }
    }

    /// Attempts to build the Lua artifacts for the specified version.
    ///
    /// Returns an error if the build fails.
    pub fn try_build(&self, version: Version) -> Result<Artifacts, Box<dyn Error>> {
        let target = self.target.as_ref().ok_or("TARGET is not set")?;
        let out_dir = self.out_dir.as_ref().ok_or("OUT_DIR is not set")?;
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let source_dir = manifest_dir.join(version.source_dir());
        let lib_dir = out_dir.join("lib");
        let include_dir = out_dir.join("include");

        if !include_dir.exists() {
            fs::create_dir_all(&include_dir)
                .context(|| format!("Cannot create '{}'", include_dir.display()))?;
        }

        let mut config = cc::Build::new();
        config.warnings(false).cargo_metadata(false).target(target);

        match &self.host {
            Some(host) => {
                config.host(host);
            }
            // Host will be taken from the environment variable
            None if env::var("HOST").is_ok() => {}
            None => {
                // If called outside of build script, set default host
                config.host(target);
            }
        }

        let lua_lib = version.lib_name().to_string();
        let mut libs = vec![lua_lib.clone()];
        // KHZ 29: Lua sources left out and extra library directories, per target
        // (both empty on every native target).
        let mut exclude: &[&str] = &[];
        let mut extra_search: Vec<PathBuf> = Vec::new();
        println!("cargo:rerun-if-env-changed=KHZ_WASI_SYSROOT");
        println!("cargo:rerun-if-env-changed=KHZ_WASM_LEGACY_EH");
        match target {
            _ if target.contains("linux") => {
                config.define("LUA_USE_LINUX", None);
            }
            _ if target.ends_with("bsd")
                || target.contains("netbsd")
                || target.contains("dragonfly") =>
            {
                config.define("LUA_USE_LINUX", None);
            }
            _ if target.ends_with("illumos") => {
                config.define("LUA_USE_POSIX", None);
            }
            _ if target.ends_with("solaris") => {
                config.define("LUA_USE_POSIX", None);
            }
            _ if target.contains("apple-darwin") => {
                match version {
                    Lua51 => config.define("LUA_USE_LINUX", None),
                    _ => config.define("LUA_USE_MACOSX", None),
                };
            }
            _ if target.contains("apple-ios") => {
                match version {
                    Lua54 | Lua55 => config.define("LUA_USE_IOS", None),
                    _ => config.define("LUA_USE_POSIX", None),
                };
            }
            _ if target.contains("windows") => {
                // Defined in Lua >= 5.3
                config.define("LUA_USE_WINDOWS", None);
            }
            _ if target.ends_with("emscripten") => {
                config
                    .define("LUA_USE_POSIX", None)
                    .flag("-sSUPPORT_LONGJMP=wasm"); // Enable setjmp/longjmp support (WASM-specific)
            }
            _ if target.contains("wasi") => {
                // WASI is posix-like, but further patches are needed to the Lua
                // source to get it compiling.
                config.define("LUA_USE_POSIX", None);

                // Bring in just enough signal-handling support to get Lua at
                // least compiling, but WASI in general does not support
                // signals.
                config.define("_WASI_EMULATED_SIGNAL", None);
                libs.push("wasi-emulated-signal".to_string());

                // https://github.com/WebAssembly/wasi-sdk/blob/main/SetjmpLongjmp.md
                // for information about getting setjmp/longjmp working.
                config.flag("-mllvm").flag("-wasm-enable-eh");
                config.flag("-mllvm").flag("-wasm-use-legacy-eh=false");
                config.flag("-mllvm").flag("-wasm-enable-sjlj");
                libs.push("setjmp".to_string());
            }
            _ if target == "wasm32-unknown-unknown" => {
                // KHZ 29 (web, D10, REQ-WEB-005, REQ-WEB-011): the browser build.
                // Compiled against a wasi-libc sysroot (`KHZ_WASI_SYSROOT`, wasi-sdk's
                // share/wasi-sysroot) with a clang whose WebAssembly backend lowers
                // setjmp/longjmp to Wasm exception handling (LLVM >= 19: the
                // __wasm_setjmp ABI of wasi-libc's libsetjmp). Legacy EH (`try`) by
                // default; `KHZ_WASM_LEGACY_EH=false` selects exnref (`try_table`).
                // See khz-wasm/khz_wasm_shim.c and KHZ_PATCHES.md.
                let sysroot = env::var("KHZ_WASI_SYSROOT").map_err(|_| {
                    "KHZ_WASI_SYSROOT must name a wasi-libc sysroot to build Lua for wasm32-unknown-unknown"
                })?;
                let legacy_eh = legacy_eh_value(env::var("KHZ_WASM_LEGACY_EH").ok().as_deref())?;
                config
                    .flag(format!("--sysroot={sysroot}"))
                    .flag("-isystem")
                    .flag(format!("{sysroot}/include/wasm32-wasip1"))
                    .flag("-mllvm")
                    .flag("-wasm-enable-sjlj")
                    .flag("-mllvm")
                    .flag(format!("-wasm-use-legacy-eh={legacy_eh}"))
                    // Same float semantics as native (R3, D9): no contraction into
                    // fused multiply-adds (said explicitly, not only through
                    // flag_if_supported below).
                    .flag("-ffp-contract=off")
                    // lstate.h's `l_signalT` is `sig_atomic_t` from <signal.h>;
                    // wasi-libc declares it only in this mode (header only: no
                    // signal function is called and wasi-emulated-signal is not
                    // linked).
                    .define("_WASI_EMULATED_SIGNAL", None)
                    // No stdout/stderr in a browser: print/warn/panic output goes
                    // nowhere (the sandbox replaces print anyway).
                    .define("lua_writestring(s,l)", Some("((void)(s),(void)(l))"))
                    .define("lua_writeline()", Some("((void)0)"))
                    .define("lua_writestringerror(s,p)", Some("((void)(s),(void)(p))"))
                    // Added before the sorted Lua sources, so the whole object
                    // list is in a fixed order.
                    .file(manifest_dir.join("khz-wasm/khz_wasm_shim.c"));
                exclude = WASM_EXCLUDED_SOURCES;
                extra_search.push(PathBuf::from(format!("{sysroot}/lib/wasm32-wasip1")));
                libs.push("setjmp".to_string());
                libs.push("c".to_string());
            }
            _ => Err(format!("don't know how to build Lua for {target}"))?,
        }

        if let Lua54 = version {
            config.define("LUA_COMPAT_5_3", None);
        }

        #[cfg(feature = "ucid")]
        if let Lua54 | Lua55 = version {
            config.define("LUA_UCID", None);
        }

        let debug = self.debug.unwrap_or(cfg!(debug_assertions));
        if debug {
            config.define("LUA_USE_APICHECK", None);
            config.debug(true);
        }

        match &self.opt_level {
            Some(opt_level) => {
                config.opt_level_str(opt_level);
            }
            // Opt level will be taken from the environment variable
            None if env::var("OPT_LEVEL").is_ok() => {}
            None => {
                // If called outside of build script, set default opt level
                config.opt_level(if debug { 0 } else { 2 });
            }
        }

        config
            .include(&source_dir)
            .warnings(false) // Suppress all warnings
            // Compile common globals like normal definitions
            .flag_if_supported("-fno-common");

        // KHZ (R3, D9): no floating-point contraction (GCC fuses `a*b + c` into
        // one FMA by default on aarch64, which rounds differently). MSVC's `cl`
        // has no such flag and does not contract by default.
        if !target.contains("msvc") {
            config.flag_if_supported("-ffp-contract=off");
        }
        config
            .add_files_by_ext(&source_dir, "c", exclude)?
            .out_dir(&lib_dir)
            .try_compile(&lua_lib)?;

        for f in &["lauxlib.h", "lua.h", "luaconf.h", "lualib.h"] {
            let from = source_dir.join(f);
            let to = include_dir.join(f);
            fs::copy(&from, &to)
                .context(|| format!("Cannot copy '{}' to '{}'", from.display(), to.display()))?;
        }

        Ok(Artifacts {
            include_dir,
            lib_dir,
            lua_lib,
            libs,
            extra_search,
        })
    }
}

impl Version {
    fn source_dir(&self) -> &'static str {
        match self {
            Lua51 => "lua-5.1.5",
            Lua52 => "lua-5.2.4",
            Lua53 => "lua-5.3.6",
            Lua54 => "lua-5.4.9",
            Lua55 => "lua-5.5.1",
        }
    }

    fn lib_name(&self) -> &'static str {
        match self {
            Lua51 => "lua5.1",
            Lua52 => "lua5.2",
            Lua53 => "lua5.3",
            Lua54 => "lua5.4",
            Lua55 => "lua5.5",
        }
    }
}

impl Artifacts {
    /// Returns the directory containing the Lua headers.
    pub fn include_dir(&self) -> &Path {
        &self.include_dir
    }

    /// Returns the directory containing the Lua libraries.
    pub fn lib_dir(&self) -> &Path {
        &self.lib_dir
    }

    /// Returns the names of the Lua libraries built.
    pub fn libs(&self) -> &[String] {
        &self.libs
    }

    /// Prints the necessary Cargo metadata for linking the Lua libraries.
    ///
    /// This method is typically called in a build script to inform Cargo
    /// about the location of the Lua libraries and how to link them.
    pub fn print_cargo_metadata(&self) {
        println!("cargo:rustc-link-search=native={}", self.lib_dir.display());
        for dir in &self.extra_search {
            println!("cargo:rustc-link-search=native={}", dir.display());
        }
        println!("cargo:rustc-link-lib=static={}", self.lua_lib);
        for lib in self.libs.iter().filter(|lib| *lib != &self.lua_lib) {
            println!("cargo:rustc-link-lib=static:-bundle={lib}");
        }
        println!("cargo:include={}", self.include_dir.display());
        println!("cargo:lib={}", self.lib_dir.display());
    }
}

trait ErrorContext<T> {
    fn context(self, f: impl FnOnce() -> String) -> Result<T, Box<dyn Error>>;
}

impl<T, E: Error> ErrorContext<T> for Result<T, E> {
    fn context(self, f: impl FnOnce() -> String) -> Result<T, Box<dyn Error>> {
        self.map_err(|e| format!("{}: {e}", f()).into())
    }
}

/// KHZ 29: the Lua sources not compiled for wasm32-unknown-unknown. The sandbox
/// never opens io, os, package or debug; khz-wasm/khz_wasm_shim.c defines their
/// openers as functions that raise.
const WASM_EXCLUDED_SOURCES: &[&str] = &["liolib.c", "loslib.c", "loadlib.c", "ldblib.c"];

/// KHZ 29: the `-wasm-use-legacy-eh` value for `KHZ_WASM_LEGACY_EH` (`None` when
/// unset). Unset means `true` (legacy Wasm EH, REQ-WEB-011); only exactly `true` or
/// `false` is accepted, so a typo never silently selects the other EH encoding.
fn legacy_eh_value(value: Option<&str>) -> Result<&'static str, String> {
    match value {
        None | Some("true") => Ok("true"),
        Some("false") => Ok("false"),
        Some(other) => Err(format!(
            "KHZ_WASM_LEGACY_EH must be \"true\" or \"false\", not {other:?}"
        )),
    }
}

/// KHZ (D9, sorted source list): the `*.<ext>` files of `dir`, without the file
/// names in `exclude`, in sorted path order. `fs::read_dir` returns the file
/// system's order (ext4 hash order with a per-file-system seed, tmpfs creation
/// order, APFS); the object order decides the archive member order and so the link
/// order and the module bytes, which must not depend on the checkout's file system.
fn sorted_sources(dir: &Path, ext: &str, exclude: &[&str]) -> Result<Vec<PathBuf>, Box<dyn Error>> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .context(|| format!("Cannot read '{}'", dir.display()))?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension() == Some(ext.as_ref()))
        .filter(|e| !exclude.iter().any(|x| e.file_name() == **x))
        .map(|e| e.path())
        .collect();
    paths.sort();
    Ok(paths)
}

trait AddFilesByExt {
    fn add_files_by_ext(
        &mut self,
        dir: &Path,
        ext: &str,
        exclude: &[&str],
    ) -> Result<&mut Self, Box<dyn Error>>;
}

impl AddFilesByExt for cc::Build {
    fn add_files_by_ext(
        &mut self,
        dir: &Path,
        ext: &str,
        exclude: &[&str],
    ) -> Result<&mut Self, Box<dyn Error>> {
        // KHZ: compile and archive in sorted order (see `sorted_sources`).
        for path in sorted_sources(dir, ext, exclude)? {
            self.file(path);
        }
        Ok(self)
    }
}

/// KHZ: the patched Lua sources (see KHZ_PATCHES.md). Including them makes
/// rustc's dep-info list these files, so cargo rebuilds Lua when they change.
#[doc(hidden)]
pub const KHZ_PATCHED_SOURCES: &[&str] = &[
    include_str!("../lua-5.4.9/lua.h"),
    include_str!("../lua-5.4.9/lstate.h"),
    include_str!("../lua-5.4.9/lstate.c"),
    include_str!("../lua-5.4.9/lstring.h"),
    include_str!("../lua-5.4.9/lstring.c"),
    include_str!("../lua-5.4.9/ldebug.c"),
    include_str!("../lua-5.4.9/lstrlib.c"),
    include_str!("../lua-5.4.9/ltablib.c"),
    include_str!("../lua-5.4.9/lutf8lib.c"),
    include_str!("../lua-5.4.9/lvm.c"),
    include_str!("../lua-5.4.9/ltm.c"),
    include_str!("../lua-5.4.9/lparser.c"),
    include_str!("../lua-5.4.9/lauxlib.c"),
    include_str!("../lua-5.4.9/lbaselib.c"),
    include_str!("../lua-5.4.9/ldo.c"),
    include_str!("../lua-5.4.9/lobject.c"),
    include_str!("../lua-5.4.9/lmathlib.c"),
    include_str!("../lua-5.4.9/ltable.c"),
    include_str!("../lua-5.4.9/lgc.c"),
    include_str!("../lua-5.4.9/lapi.c"),
    include_str!("../lua-5.4.9/lzio.c"),
    include_str!("../lua-5.4.9/llimits.h"),
    include_str!("../lua-5.4.9/lobject.h"),
    include_str!("../lua-5.4.9/lfunc.c"),
    include_str!("../lua-5.4.9/lkhznum.c"),
    include_str!("../lua-5.4.9/luaconf.h"),
    include_str!("../lua-5.4.9/lkhzmem.h"),
    include_str!("../lua-5.4.9/lmem.h"),
    include_str!("../lua-5.4.9/lmem.c"),
    include_str!("../lua-5.4.9/lgc.h"),
    include_str!("../lua-5.4.9/lundump.c"),
    include_str!("../khz-wasm/khz_wasm_shim.c"),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// The 32 `*.c` files of the vendored lua-5.4.9.
    const LUA_C_FILES: &[&str] = &[
        "lapi.c",
        "lauxlib.c",
        "lbaselib.c",
        "lcode.c",
        "lcorolib.c",
        "lctype.c",
        "ldblib.c",
        "ldebug.c",
        "ldo.c",
        "ldump.c",
        "lfunc.c",
        "lgc.c",
        "linit.c",
        "liolib.c",
        "llex.c",
        "lmathlib.c",
        "lmem.c",
        "loadlib.c",
        "lobject.c",
        "lopcodes.c",
        "loslib.c",
        "lparser.c",
        "lstate.c",
        "lstring.c",
        "lstrlib.c",
        "ltable.c",
        "ltablib.c",
        "ltm.c",
        "lundump.c",
        "lutf8lib.c",
        "lvm.c",
        "lzio.c",
    ];

    /// A fresh, empty std temp directory (removed on drop).
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> TempDir {
            use std::sync::atomic::{AtomicU32, Ordering};
            static N: AtomicU32 = AtomicU32::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            let dir = env::temp_dir().join(format!("khz-lua-src-{}-{tag}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Writes `names` into a new directory, in the given order, plus a header and a
    /// file without extension that must never be listed.
    fn dir_written_in(tag: &str, names: &[&str]) -> TempDir {
        let d = TempDir::new(tag);
        for name in names {
            fs::write(d.0.join(name), b"/* c */\n").unwrap();
        }
        fs::write(d.0.join("lua.h"), b"/* h */\n").unwrap();
        fs::write(d.0.join("Makefile"), b"\n").unwrap();
        d
    }

    fn file_names(paths: &[PathBuf]) -> Vec<String> {
        paths
            .iter()
            .map(|p| p.file_name().unwrap().to_str().unwrap().to_string())
            .collect()
    }

    /// D9, REQ-WEB-005 (sorted source list): the compiled file list is sorted and
    /// the same whatever order the directory's files were written in (the file
    /// system's listing order must not reach the archive or the module bytes).
    #[test]
    fn source_list_is_sorted_whatever_the_write_order() {
        let mut reversed: Vec<&str> = LUA_C_FILES.to_vec();
        reversed.reverse();
        // A fixed permutation (stride 7, coprime with the length).
        let n = LUA_C_FILES.len();
        let shuffled: Vec<&str> = (0..n).map(|i| LUA_C_FILES[(i * 7 + 3) % n]).collect();
        assert_ne!(shuffled, LUA_C_FILES.to_vec());
        assert_ne!(shuffled, reversed);

        let mut expected: Vec<String> = LUA_C_FILES.iter().map(|s| s.to_string()).collect();
        expected.sort();

        let mut lists = Vec::new();
        for (tag, order) in [
            ("fwd", LUA_C_FILES.to_vec()),
            ("rev", reversed),
            ("shuf", shuffled),
        ] {
            let d = dir_written_in(tag, &order);
            let paths = sorted_sources(&d.0, "c", &[]).unwrap();
            assert!(paths.iter().all(|p| p.parent() == Some(d.0.as_path())));
            let names = file_names(&paths);
            assert_eq!(names, expected, "{tag}: sorted list of every .c file");
            let mut copy = paths.clone();
            copy.sort();
            assert_eq!(copy, paths, "{tag}: full paths are in sorted order");
            lists.push(names);
        }
        assert_eq!(lists[0], lists[1]);
        assert_eq!(lists[0], lists[2]);
    }

    /// REQ-WEB-011, D9: the wasm32 exclude list leaves out exactly liolib.c,
    /// loslib.c, loadlib.c and ldblib.c (the rest stays sorted); an empty list, as
    /// on every native target, compiles them all.
    #[test]
    fn exclude_list_is_honoured() {
        let d = dir_written_in("excl", LUA_C_FILES);
        let all = file_names(&sorted_sources(&d.0, "c", &[]).unwrap());
        assert_eq!(all.len(), LUA_C_FILES.len());
        for lib in ["liolib.c", "loslib.c", "loadlib.c", "ldblib.c"] {
            assert!(
                all.iter().any(|n| n == lib),
                "{lib} compiled with an empty exclude list"
            );
        }

        let wasm = file_names(&sorted_sources(&d.0, "c", WASM_EXCLUDED_SOURCES).unwrap());
        assert_eq!(wasm.len(), LUA_C_FILES.len() - 4);
        for lib in ["liolib.c", "loslib.c", "loadlib.c", "ldblib.c"] {
            assert!(
                !wasm.iter().any(|n| n == lib),
                "{lib} must not be compiled for wasm32"
            );
        }
        let expected: Vec<String> = all
            .iter()
            .filter(|n| !WASM_EXCLUDED_SOURCES.contains(&n.as_str()))
            .cloned()
            .collect();
        assert_eq!(wasm, expected);
        assert!(sorted_sources(&d.0.join("missing"), "c", &[]).is_err());
    }

    /// REQ-WEB-011: `KHZ_WASM_LEGACY_EH` unset selects legacy Wasm EH; exactly
    /// "true" or "false" is accepted and anything else is an error.
    #[test]
    fn legacy_eh_parsing() {
        assert_eq!(legacy_eh_value(None), Ok("true"));
        assert_eq!(legacy_eh_value(Some("true")), Ok("true"));
        assert_eq!(legacy_eh_value(Some("false")), Ok("false"));
        for bad in ["", "1", "0", "TRUE", "False", "yes", " true", "true\n"] {
            let err = legacy_eh_value(Some(bad)).unwrap_err();
            assert!(err.contains("KHZ_WASM_LEGACY_EH"), "{bad:?}: {err}");
        }
    }
}
