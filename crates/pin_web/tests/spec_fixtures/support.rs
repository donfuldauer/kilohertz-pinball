//! Shared black-box support of the #177 KP-083 Independent Tester spec tests
//! (`tests/spec_web_*.rs`). Everything here is built from the brief and the
//! public APIs of `pin_sim`, `pin_assets` and `pin_core` only; nothing is
//! taken from `pin_web`'s implementation.
//!
//! * Bundles: each included table is built with its own `build.sh`
//!   (`tables/<table>/build.sh <out>`, the table contract), once per source
//!   state (table and generator inputs), and zipped by the tiny zip writer
//!   below ([`ZipBuilder`]). The `rules.wasm` variant is the same folder with
//!   `script_entry` set to `rules.wasm`.
//! * Recordings: bot games ([`bot_recording`], `pin_sim::autoplay::Bot`),
//!   input recordings of this file's own pattern ([`input_recording`],
//!   `pin_sim::replay::Recorder`) and a multiball recording ([`mb8`]): a bot
//!   game with a spawn prelude of 8 balls in the documented
//!   `SpawnPrelude` format, written here byte by byte.
//! * The oracle ([`oracle_digests`]): drives the desktop `pin_sim` (its
//!   built-in Lua and wasmtime backends) and computes per tick `state_hash`,
//!   [`oracle_ext_hash`] and [`oracle_queue_hash`] exactly as the brief
//!   defines them.
#![allow(dead_code)]

use pin_assets::{Vfs, ZipLimits};
use pin_core::HostCommandQueue;
use pin_core::input::{CabinetAxis, CabinetInput, InputEvent};
use pin_core::sim::{SimStep, TICK_NS};
use pin_sim::autoplay::{Bot, SkillLevel, TableInfo};
use pin_sim::hash::Fnv64;
use pin_sim::replay::{GameRecording, Recorder, Recording, apply_game_op};
use pin_sim::{SimConfig, Simulation};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::{fs, io};

/// The included tables (each has `rules.lua` and `rules.wasm`).
pub const TABLES: [&str; 3] = ["apex_circuit", "sky_deck", "feature_lab"];

/// The rules backend a bundle selects through `script_entry`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rules {
    /// `rules.lua` (the vendored Lua).
    Lua,
    /// `rules.wasm` (wasmtime natively, wasmi on the web).
    Wasm,
}

impl Rules {
    /// Both backends.
    pub const BOTH: [Rules; 2] = [Rules::Lua, Rules::Wasm];

    /// `lua` / `wasm`.
    pub fn name(self) -> &'static str {
        match self {
            Rules::Lua => "lua",
            Rules::Wasm => "wasm",
        }
    }
}

/// The recording formats (`0` game, `1` input, as the module's `kind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `GameRecording` (`KHZGAME`).
    Game,
    /// `Recording` (`KHZREPL`).
    Input,
}

impl Kind {
    /// The CLI word (`game` / `input`).
    pub fn word(self) -> &'static str {
        match self {
            Kind::Game => "game",
            Kind::Input => "input",
        }
    }

    /// The module's `kind` number.
    pub fn number(self) -> u8 {
        match self {
            Kind::Game => 0,
            Kind::Input => 1,
        }
    }

    /// The `pin_web` kind.
    pub fn web(self) -> pin_web::headless::RecordingKind {
        match self {
            Kind::Game => pin_web::headless::RecordingKind::Game,
            Kind::Input => pin_web::headless::RecordingKind::Input,
        }
    }
}

// ---------------------------------------------------------------- paths

/// The worktree root.
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("worktree root")
}

/// A fresh scratch directory under the test target dir.
pub fn scratch(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "spec_web_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

/// Runs `f` on a thread with a 64 MiB stack (wasmtime and the Lua VM
/// recurse; the simulation is large).
pub fn big_stack<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    std::thread::Builder::new()
        .name("spec-web-sim".into())
        .stack_size(64 << 20)
        .spawn(f)
        .expect("spawn")
        .join()
        .unwrap_or_else(|e| std::panic::resume_unwind(e))
}

// ---------------------------------------------------------------- hashing

/// FNV-1a 64 of `bytes` (offset 0xcbf29ce484222325, prime 0x100000001b3),
/// written out here so the oracle does not depend on the code under test.
pub fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// CRC-32 (IEEE) state for the zip writer.
#[derive(Clone, Copy)]
pub struct Crc32(u32);

fn crc_table() -> &'static [u32; 256] {
    static T: OnceLock<[u32; 256]> = OnceLock::new();
    T.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, slot) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            *slot = c;
        }
        t
    })
}

impl Crc32 {
    /// A fresh state.
    pub fn new() -> Self {
        Crc32(0xFFFF_FFFF)
    }

    /// Feeds bytes.
    pub fn update(&mut self, bytes: &[u8]) {
        let t = crc_table();
        let mut c = self.0;
        for &b in bytes {
            c = t[((c ^ u32::from(b)) & 0xFF) as usize] ^ (c >> 8);
        }
        self.0 = c;
    }

    /// Feeds `n` copies of `byte`.
    pub fn update_repeat(&mut self, byte: u8, n: u64) {
        let t = crc_table();
        let mut c = self.0;
        for _ in 0..n {
            c = t[((c ^ u32::from(byte)) & 0xFF) as usize] ^ (c >> 8);
        }
        self.0 = c;
    }

    /// The CRC.
    pub fn finish(self) -> u32 {
        self.0 ^ 0xFFFF_FFFF
    }
}

/// CRC-32 of `bytes`.
pub fn crc32(bytes: &[u8]) -> u32 {
    let mut c = Crc32::new();
    c.update(bytes);
    c.finish()
}

// ---------------------------------------------------------------- zip writer

/// Compression method 0 (stored).
pub const STORED: u16 = 0;
/// Compression method 8 (deflate).
pub const DEFLATED: u16 = 8;

/// A minimal zip writer (local headers, central directory, end record; no
/// zip64), enough for bundles and the hostile corpus.
#[derive(Default)]
pub struct ZipBuilder {
    out: Vec<u8>,
    central: Vec<u8>,
    count: u32,
}

/// Unix external attributes of a regular file (`0o100644`).
pub const ATTR_FILE: u32 = 0o100_644 << 16;
/// Unix external attributes of a symbolic link (`0o120777`).
pub const ATTR_SYMLINK: u32 = 0o120_777 << 16;

impl ZipBuilder {
    /// An empty archive.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a stored regular file.
    pub fn stored(&mut self, name: &str, data: &[u8]) -> &mut Self {
        let size = u32::try_from(data.len()).expect("small entry");
        self.raw(name, STORED, crc32(data), data, size, ATTR_FILE)
    }

    /// Adds an entry with explicit method, CRC, compressed bytes, declared
    /// uncompressed size and external attributes (made by Unix).
    pub fn raw(
        &mut self,
        name: &str,
        method: u16,
        crc: u32,
        compressed: &[u8],
        size: u32,
        attr: u32,
    ) -> &mut Self {
        let offset = u32::try_from(self.out.len()).expect("small archive");
        let csize = u32::try_from(compressed.len()).expect("small entry");
        let name_len = u16::try_from(name.len()).expect("short name");
        // Local file header.
        self.out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        self.out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        self.out.extend_from_slice(&0u16.to_le_bytes()); // flags
        self.out.extend_from_slice(&method.to_le_bytes());
        self.out.extend_from_slice(&0u16.to_le_bytes()); // time
        self.out.extend_from_slice(&0x0021u16.to_le_bytes()); // date 1980-01-01
        self.out.extend_from_slice(&crc.to_le_bytes());
        self.out.extend_from_slice(&csize.to_le_bytes());
        self.out.extend_from_slice(&size.to_le_bytes());
        self.out.extend_from_slice(&name_len.to_le_bytes());
        self.out.extend_from_slice(&0u16.to_le_bytes()); // extra
        self.out.extend_from_slice(name.as_bytes());
        self.out.extend_from_slice(compressed);
        // Central directory record.
        let c = &mut self.central;
        c.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        c.extend_from_slice(&((3u16 << 8) | 20).to_le_bytes()); // made by Unix
        c.extend_from_slice(&20u16.to_le_bytes());
        c.extend_from_slice(&0u16.to_le_bytes());
        c.extend_from_slice(&method.to_le_bytes());
        c.extend_from_slice(&0u16.to_le_bytes());
        c.extend_from_slice(&0x0021u16.to_le_bytes());
        c.extend_from_slice(&crc.to_le_bytes());
        c.extend_from_slice(&csize.to_le_bytes());
        c.extend_from_slice(&size.to_le_bytes());
        c.extend_from_slice(&name_len.to_le_bytes());
        c.extend_from_slice(&0u16.to_le_bytes()); // extra
        c.extend_from_slice(&0u16.to_le_bytes()); // comment
        c.extend_from_slice(&0u16.to_le_bytes()); // disk
        c.extend_from_slice(&0u16.to_le_bytes()); // internal attributes
        c.extend_from_slice(&attr.to_le_bytes());
        c.extend_from_slice(&offset.to_le_bytes());
        c.extend_from_slice(name.as_bytes());
        self.count += 1;
        self
    }

    /// The archive bytes.
    pub fn finish(&self) -> Vec<u8> {
        let mut out = self.out.clone();
        let cd_offset = u32::try_from(out.len()).expect("small archive");
        out.extend_from_slice(&self.central);
        let n = u16::try_from(self.count).expect("at most 65535 entries");
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&n.to_le_bytes());
        out.extend_from_slice(&n.to_le_bytes());
        out.extend_from_slice(
            &u32::try_from(self.central.len())
                .expect("small")
                .to_le_bytes(),
        );
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }
}

/// LSB-first bit writer for the deflate synthesiser.
struct Bits {
    out: Vec<u8>,
    acc: u64,
    n: u32,
}

impl Bits {
    fn new() -> Self {
        Self {
            out: Vec::new(),
            acc: 0,
            n: 0,
        }
    }

    /// Writes `len` bits of `v`, LSB first.
    fn put(&mut self, v: u32, len: u32) {
        self.acc |= u64::from(v) << self.n;
        self.n += len;
        while self.n >= 8 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.n -= 8;
        }
    }

    /// Writes a Huffman code (MSB first, as deflate stores codes).
    fn code(&mut self, code: u32, len: u32) {
        let mut rev = 0;
        for i in 0..len {
            rev |= ((code >> i) & 1) << (len - 1 - i);
        }
        self.put(rev, len);
    }

    fn finish(mut self) -> Vec<u8> {
        if self.n > 0 {
            self.out.push(self.acc as u8);
        }
        self.out
    }
}

/// A raw deflate stream (one fixed-Huffman block) of `size` bytes made of
/// units "one literal, then `matches` × (length 258, distance 1)", plus
/// literal padding; returns the stream and the CRC-32 of the content. One
/// match per literal gives a ratio just under 100 (≈ 98.7), two give ≈ 121.
/// Memory stays at the compressed size: the content is never materialised.
pub fn synth_deflate(size: u64, matches: u32) -> (Vec<u8>, u32) {
    let mut bits = Bits::new();
    let mut crc = Crc32::new();
    bits.put(1, 1); // BFINAL
    bits.put(1, 2); // BTYPE = 01, fixed Huffman
    let lit = |bits: &mut Bits, crc: &mut Crc32, b: u8| {
        // Literals 0..=143: 8-bit codes 0x30 + b.
        assert!(b < 144);
        bits.code(0x30 + u32::from(b), 8);
        crc.update(&[b]);
    };
    let unit = 1 + 258 * u64::from(matches);
    let mut left = size;
    let mut k = 0u8;
    while left >= unit {
        let b = b'a' + (k % 26);
        k = k.wrapping_add(1);
        lit(&mut bits, &mut crc, b);
        for _ in 0..matches {
            bits.code(0xC0 + (285 - 280), 8); // length 258
            bits.code(0, 5); // distance code 0 = distance 1
            crc.update_repeat(b, 258);
        }
        left -= unit;
    }
    while left > 0 {
        lit(&mut bits, &mut crc, b'z');
        left -= 1;
    }
    bits.code(0, 7); // end of block (256)
    (bits.finish(), crc.finish())
}

/// Adds a deflated entry of `size` synthetic bytes ([`synth_deflate`]).
pub fn add_synth(z: &mut ZipBuilder, name: &str, size: u64, matches: u32) {
    let (data, crc) = synth_deflate(size, matches);
    z.raw(
        name,
        DEFLATED,
        crc,
        &data,
        u32::try_from(size).expect("under 4 GiB"),
        ATTR_FILE,
    );
}

/// Every regular file under `dir` (relative `/` paths, sorted).
pub fn files_under(dir: &Path) -> Vec<(String, PathBuf)> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .expect("read dir")
            .map(|e| e.expect("dir entry").path())
            .collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                walk(root, &p, out);
            } else if p.is_file() {
                let rel = p
                    .strip_prefix(root)
                    .expect("under root")
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                out.push((rel, p));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

/// A stored zip of every file under `dir`.
pub fn zip_dir(dir: &Path) -> Vec<u8> {
    let mut z = ZipBuilder::new();
    for (rel, p) in files_under(dir) {
        z.stored(&rel, &std::fs::read(&p).expect("read bundle file"));
    }
    z.finish()
}

// ---------------------------------------------------------------- bundles

pub(super) const GENERATOR_CRATES: [&str; 5] = [
    "pin_tablegen",
    "pin_assetgen",
    "pin_core",
    "pin_assets",
    "pin_physics",
];

/// A table's inputs include both generators, their local dependencies, and
/// the TOML data compiled into pin_core. Cargo can rebuild a changed tool
/// only if this cache lets build.sh run in the first place.
pub(super) fn bundle_stamp(root: &Path, table: &str) -> String {
    let mut h = Fnv64::new();
    let mut add = |name: &str| {
        let bytes = std::fs::read(root.join(name)).expect("read bundle input");
        h.write(name.as_bytes());
        h.write_u8(0);
        h.write_u64(bytes.len() as u64);
        h.write(&bytes);
    };
    for path in ["Cargo.toml", "Cargo.lock", "physics_defaults.toml"] {
        add(path);
    }
    let mut trees = vec![format!("tables/{table}"), "crates/pin_core/data".to_owned()];
    for dependency in GENERATOR_CRATES {
        add(&format!("crates/{dependency}/Cargo.toml"));
        trees.push(format!("crates/{dependency}/src"));
    }
    for tree in trees {
        for (rel, _) in files_under(&root.join(&tree)) {
            add(&format!("{tree}/{rel}"));
        }
    }
    format!("{:016x}", h.finish())
}

/// Builds `tables/<table>/build.sh <out>` once per source state into
/// `<CARGO_TARGET_TMPDIR>/spec_web_bundles/<table>-<stamp>`. Published
/// folders are immutable so another checkout can never remove a reader's kit.
fn build_lua_dir(table: &str) -> PathBuf {
    let root = repo_root();
    let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join("spec_web_bundles");
    std::fs::create_dir_all(&base).expect("bundle cache dir");
    let stamp = bundle_stamp(&root, table);
    cached_bundle(&base, table, &stamp, |tmp| {
        let o = std::process::Command::new("sh")
            .arg(format!("tables/{table}/build.sh"))
            .arg(tmp)
            .current_dir(&root)
            .output()?;
        if !o.status.success() {
            return Err(io::Error::other(format!(
                "tables/{table}/build.sh failed ({}):\n{}\n{}",
                o.status,
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            )));
        }
        Ok(())
    })
    .unwrap_or_else(|e| panic!("build or publish {table}-{stamp}: {e}"))
}

enum BundleState {
    Absent,
    Incomplete,
    Ready,
}

// Only NotFound permits recovery. Never move a link, an unexpected file
// or a directory whose completion marker could not be inspected.
fn bundle_state(dir: &Path) -> io::Result<BundleState> {
    match dir.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BundleState::Absent),
        Err(e) => return Err(e),
        Ok(m) if !m.is_dir() => return Err(io::Error::other("expected bundle directory")),
        Ok(_) => {}
    }
    match dir.join("table.toml").symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(BundleState::Incomplete),
        Err(e) => Err(e),
        Ok(m) if m.is_file() => Ok(BundleState::Ready),
        Ok(_) => Err(io::Error::other("expected regular table.toml")),
    }
}

pub(super) fn cached_bundle(
    base: &Path,
    table: &str,
    stamp: &str,
    build: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<PathBuf> {
    let out = base.join(format!("{table}-{stamp}"));
    if matches!(bundle_state(&out)?, BundleState::Ready) {
        return Ok(out);
    }

    // Nextest processes can miss concurrently. Recheck after locking and
    // keep the lock through publication. Readers of a ready kit never wait.
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(base.join(format!("{table}.lock")))?;
    lock.lock()?;
    if matches!(bundle_state(&out)?, BundleState::Ready) {
        return Ok(out);
    }

    // Reserve fresh names for both siblings on the same filesystem, even
    // if an interrupted builder left scratch directories behind.
    let stage = loop {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = base.join(format!("{table}.tmp{}-{id}", std::process::id()));
        match fs::create_dir(&path) {
            Ok(()) => break path,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let publish = || -> io::Result<()> {
        let tmp = stage.join("new");
        fs::create_dir(&tmp)?;
        build(&tmp)?;
        if !matches!(bundle_state(&tmp)?, BundleState::Ready) {
            return Err(io::Error::other("build omitted table.toml"));
        }

        // CI can restore just the directory tree (including display/).
        // Rename cannot replace that nonempty shell. Quarantine it only
        // after the replacement is complete, never touching a ready kit.
        match bundle_state(&out)? {
            BundleState::Ready => return Ok(()),
            BundleState::Incomplete => fs::rename(&out, stage.join("incomplete"))?,
            BundleState::Absent => {}
        }
        fs::rename(&tmp, &out)
    };
    let result = publish();
    let cleanup = fs::remove_dir_all(&stage);
    result?;
    cleanup?;
    Ok(out)
}

/// The `rules.wasm` variant: a copy of the Lua folder whose `table.toml`
/// selects `rules.wasm`.
fn wasm_dir_from(lua: &Path, table: &str) -> PathBuf {
    let out = scratch(&format!("{table}_wasm"));
    for (rel, p) in files_under(lua) {
        let dst = out.join(&rel);
        std::fs::create_dir_all(dst.parent().expect("parent")).expect("mkdir");
        std::fs::copy(p, dst).expect("copy");
    }
    let toml = std::fs::read_to_string(out.join("table.toml")).expect("table.toml");
    let n = toml.matches("script_entry = \"rules.lua\"").count();
    assert_eq!(n, 1, "{table}: one script_entry = \"rules.lua\" line");
    let toml = toml.replace(
        "script_entry = \"rules.lua\"",
        "script_entry = \"rules.wasm\"",
    );
    std::fs::write(out.join("table.toml"), toml).expect("write table.toml");
    assert!(
        out.join("rules.wasm").is_file(),
        "{table}: rules.wasm in bundle"
    );
    out
}

/// A built bundle folder and its zip bytes.
pub struct Bundle {
    /// The folder.
    pub dir: PathBuf,
    /// The stored zip of the folder (this file's writer).
    pub zip: Vec<u8>,
}

/// The bundle of `table` with `rules` (built once per test binary).
pub fn bundle(table: &str, rules: Rules) -> &'static Bundle {
    static CELLS: [OnceLock<Bundle>; 6] = [
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
    ];
    let t = TABLES
        .iter()
        .position(|t| *t == table)
        .unwrap_or_else(|| panic!("unknown table {table}"));
    let i = t * 2 + usize::from(rules == Rules::Wasm);
    CELLS[i].get_or_init(|| {
        let lua = {
            static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let _g = LOCK
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            build_lua_dir(table)
        };
        let dir = match rules {
            Rules::Lua => lua,
            Rules::Wasm => wasm_dir_from(&lua, table),
        };
        let zip = zip_dir(&dir);
        Bundle { dir, zip }
    })
}

/// The CI replay fixture (`crates/pin_sim/tests/fixtures/replay_table`) as a
/// zip, and its committed 10 000-tick golden `state_hash`.
pub fn ci_fixture() -> (Vec<u8>, PathBuf, u64) {
    let dir = repo_root().join("crates/pin_sim/tests/fixtures/replay_table");
    let golden = std::fs::read_to_string(
        repo_root().join("crates/pin_sim/tests/fixtures/replay_table.golden"),
    )
    .expect("replay_table.golden");
    let hex = golden
        .trim()
        .strip_prefix("state_hash=")
        .expect("state_hash= line");
    let h = u64::from_str_radix(hex, 16).expect("hex golden");
    (zip_dir(&dir), dir, h)
}

/// Loads `zip` natively (desktop `pin_sim`, built-in backends) with `seed`.
pub fn native_sim(zip: &[u8], seed: u64) -> Simulation {
    let vfs = Vfs::from_zip_bytes(zip.to_vec(), ZipLimits::default()).expect("native zip opens");
    Simulation::load_from_vfs(
        &vfs,
        SimConfig {
            seed,
            ..SimConfig::default()
        },
    )
    .unwrap_or_else(|e| panic!("native load: {e}"))
}

// ---------------------------------------------------------------- recordings

/// Seed of every recording here (not the default seed, so a runner that
/// ignored the recording's seed would differ).
pub const SEED: u64 = 0x00C0_FFEE_0177;

/// A bot game of `ticks` ticks on `table` (Lua bundle), as `GameRecording`
/// bytes: the bot plays from tick 1 (it starts the game itself).
pub fn bot_recording(table: &str, ticks: u64, seed: u64) -> Vec<u8> {
    let b = bundle(table, Rules::Lua);
    let info = TableInfo::load(&b.dir).expect("table info");
    let mut sim = native_sim(&b.zip, seed);
    let mut rec = GameRecording::new(seed, sim.table_hash());
    let mut bot = Bot::new(seed ^ 0x5A5A, SkillLevel::Standard).with_table(&info);
    for _ in 0..ticks {
        bot.tick_recorded(&mut sim, &mut rec);
        sim.advance(1);
    }
    rec.ticks = ticks;
    rec.to_bytes()
}

/// This file's input pattern for `tick` (1-based): start at 20..120, launch
/// every 3000 ticks, flippers on co-prime periods, an upper-flipper press,
/// a nudge and a tilt-free axis sweep.
pub fn pattern(tick: u64, out: &mut Vec<InputEvent>) {
    let ts = (tick - 1) * TICK_NS + TICK_NS / 3;
    let mut b = |i, p| out.push(InputEvent::button(ts, i, p));
    match tick {
        20 => b(CabinetInput::Start, true),
        120 => b(CabinetInput::Start, false),
        _ => {}
    }
    match tick % 3000 {
        400 => b(CabinetInput::Launch, true),
        520 => b(CabinetInput::Launch, false),
        _ => {}
    }
    match tick % 293 {
        31 => b(CabinetInput::LeftFlipper, true),
        101 => b(CabinetInput::LeftFlipper, false),
        _ => {}
    }
    match tick % 389 {
        150 => b(CabinetInput::RightFlipper, true),
        240 => b(CabinetInput::RightFlipper, false),
        _ => {}
    }
    match tick % 1709 {
        800 => b(CabinetInput::RightUpper, true),
        860 => b(CabinetInput::RightUpper, false),
        _ => {}
    }
    match tick % 2203 {
        1000 => out.push(InputEvent::axis(ts, CabinetAxis::NudgeX, 0.4)),
        1001 => out.push(InputEvent::axis(ts, CabinetAxis::NudgeX, 0.0)),
        1500 => out.push(InputEvent::axis(ts, CabinetAxis::NudgeY, -0.3)),
        1502 => out.push(InputEvent::axis(ts, CabinetAxis::NudgeY, 0.0)),
        _ => {}
    }
}

/// An input `Recording` of [`pattern`] over `ticks` ticks on `zip`.
pub fn input_recording_on(zip: &[u8], ticks: u64, seed: u64) -> Vec<u8> {
    let mut rec = Recorder::new(native_sim(zip, seed));
    let mut ev = Vec::new();
    for t in 1..=ticks {
        ev.clear();
        pattern(t, &mut ev);
        rec.step(&ev);
    }
    rec.finish().1.to_bytes()
}

/// [`input_recording_on`] the Lua bundle of `table`.
pub fn input_recording(table: &str, ticks: u64, seed: u64) -> Vec<u8> {
    input_recording_on(&bundle(table, Rules::Lua).zip, ticks, seed)
}

/// One spawn of the documented prelude.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spawn {
    /// Tick the ball is spawned before (≥ 1).
    pub tick: u64,
    /// Index into `BUILTIN_PROFILE_NAMES`.
    pub profile: u16,
    /// Layer 0..=7.
    pub layer: u8,
    /// Position, m.
    pub pos: [f32; 3],
    /// Velocity, m/s.
    pub vel: [f32; 3],
}

/// The `SpawnPrelude` bytes (rustdoc format: magic `KHZSPWN\0`, version
/// u32 1, count u32, 36-byte spawns, FNV-1a 64 of every byte before it).
pub fn prelude_bytes(spawns: &[Spawn]) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(b"KHZSPWN\0");
    v.extend_from_slice(&1u32.to_le_bytes());
    v.extend_from_slice(&u32::try_from(spawns.len()).expect("few").to_le_bytes());
    for s in spawns {
        v.extend_from_slice(&s.tick.to_le_bytes());
        v.extend_from_slice(&s.profile.to_le_bytes());
        v.push(s.layer);
        v.push(0);
        for x in s.pos.iter().chain(&s.vel) {
            v.extend_from_slice(&x.to_le_bytes());
        }
    }
    let h = fnv1a(&v);
    v.extend_from_slice(&h.to_le_bytes());
    v
}

/// Splits this file's prelude off `bytes` (none when the magic is absent).
pub fn split_prelude(bytes: &[u8]) -> (Vec<Spawn>, &[u8]) {
    if !bytes.starts_with(b"KHZSPWN\0") {
        return (Vec::new(), bytes);
    }
    let n = u32::from_le_bytes(bytes[12..16].try_into().expect("4")) as usize;
    let mut spawns = Vec::new();
    let f = |o: usize| f32::from_le_bytes(bytes[o..o + 4].try_into().expect("4"));
    for i in 0..n {
        let o = 16 + 36 * i;
        spawns.push(Spawn {
            tick: u64::from_le_bytes(bytes[o..o + 8].try_into().expect("8")),
            profile: u16::from_le_bytes(bytes[o + 8..o + 10].try_into().expect("2")),
            layer: bytes[o + 10],
            pos: [f(o + 12), f(o + 16), f(o + 20)],
            vel: [f(o + 24), f(o + 28), f(o + 32)],
        });
    }
    let end = 16 + 36 * n;
    let h = u64::from_le_bytes(bytes[end..end + 8].try_into().expect("8"));
    assert_eq!(h, fnv1a(&bytes[..end]), "prelude checksum");
    (spawns, &bytes[end + 8..])
}

/// A multiball recording ("mb8"): a bot game of `ticks` ticks on `table`
/// with a prelude that puts 8 more steel balls on the table, one every 400
/// ticks from tick 1200, each where (and as fast as) the bot game's own
/// ball was 700 ticks earlier (a reachable playfield state).
pub fn mb8(table: &str, ticks: u64, seed: u64) -> Vec<u8> {
    let game = bot_recording(table, ticks, seed);
    let rec = GameRecording::from_bytes(&game).expect("own game");
    let mut sim = native_sim(&bundle(table, Rules::Lua).zip, seed);
    let steel = pin_core::profiles::BUILTIN_PROFILE_NAMES
        .iter()
        .position(|n| *n == "standard_steel")
        .expect("steel") as u16;
    let mut want: Vec<u64> = (0..8).map(|i| 1200 + 400 * i - 700).collect();
    let mut spawns = Vec::new();
    let mut next = 0usize;
    while sim.tick() < rec.ticks && !want.is_empty() {
        let now = sim.tick() + 1;
        while let Some(&(t, op)) = rec.ops.get(next) {
            if t > now {
                break;
            }
            apply_game_op(&mut sim, op).expect("op");
            next += 1;
        }
        sim.advance(1);
        if sim.tick() >= want[0] {
            let s = sim.snapshot();
            if let Some(b) = s.balls().first() {
                spawns.push(Spawn {
                    tick: want[0] + 700,
                    profile: steel,
                    layer: b.layer,
                    pos: b.position_m,
                    vel: b.velocity_m_s,
                });
                want.remove(0);
            } else {
                // No ball yet: try again a few ticks later.
                want[0] += 25;
            }
        }
    }
    assert_eq!(spawns.len(), 8, "{table}: 8 spawn points from the bot game");
    let mut out = prelude_bytes(&spawns);
    out.extend_from_slice(&game);
    out
}

// ---------------------------------------------------------------- oracle

/// The brief's `ext_hash(sim)`, using only public `pin_sim` accessors.
pub fn oracle_ext_hash(sim: &Simulation) -> u64 {
    let mut h = Fnv64::new();
    h.write_u64(sim.state_hash());
    let s = sim.snapshot();
    h.write_u64(s.tick);
    h.write_u8(s.ball_count);
    for b in s.balls() {
        for v in b
            .position_m
            .iter()
            .chain(&b.velocity_m_s)
            .chain(&b.angular_velocity_rad_s)
        {
            h.write_f32(*v);
        }
        for v in &b.orientation {
            h.write_f32(*v);
        }
        h.write_u32(u32::from(b.profile.0));
        h.write_u8(b.layer);
    }
    for f in s.flippers() {
        h.write_u32(u32::from(f.id.0));
        h.write_f32(f.angle_rad);
        h.write_f32(f.angular_velocity_rad_s);
        h.write_f32(f.zipper_offset_m);
    }
    for m in s.dynamic_meshes() {
        for v in m.position_m.iter().chain(&m.orientation) {
            h.write_f32(*v);
        }
    }
    for l in &s.lamps {
        h.write_f32(*l);
    }
    for g in &s.gi {
        h.write_f32(*g);
    }
    for bh in sim.ball_handles() {
        h.write_f32(sim.magnetisation(bh));
    }
    let c = sim.counters();
    for v in [
        c.edges_dropped,
        c.haptics_dropped,
        c.inputs_dropped,
        c.spawns_failed,
        c.ball_events_dropped,
        c.balls_drained,
        c.balls_escaped,
    ] {
        h.write_u32(v);
    }
    for k in 0..64u16 {
        h.write_i64(sim.persist(k));
    }
    let q = sim.last_commands();
    for (c, ms) in &q.coil_pulses {
        h.write_u32((u32::from(c.0) << 16) | u32::from(*ms));
    }
    h.write_u8(0xA0);
    for (c, on) in &q.coil_holds {
        h.write_u32((u32::from(c.0) << 1) | u32::from(*on));
    }
    h.write_u8(0xA1);
    for (m, p) in &q.magnets {
        h.write_u32(u32::from(m.0));
        h.write_f32(*p);
    }
    h.write_u8(0xA2);
    for (l, i) in &q.lamps {
        h.write_u32(u32::from(l.0));
        h.write_f32(*i);
    }
    h.write_u8(0xA3);
    for (p, s) in &q.scores {
        h.write_u8(*p);
        h.write_i64(*s);
    }
    h.write_u8(0xA4);
    for s in &q.display_scenes {
        h.write_u32(u32::from(s.0));
    }
    for (s, g) in &q.sounds {
        h.write_u32(u32::from(s.0));
        h.write_f32(*g);
    }
    for e in sim.haptic_events() {
        h.write_u64(e.tick);
        h.write_u32(u32::from(e.source));
        h.write_f32(e.strength);
    }
    h.finish()
}

/// `f32` bits for the queue encoding (NaN as the one canonical pattern,
/// D9 / REQ-WEB-002; every finite value bit for bit).
fn f32_bits(v: f32) -> [u8; 4] {
    if v.is_nan() {
        0x7fc0_0000u32.to_le_bytes()
    } else {
        v.to_bits().to_le_bytes()
    }
}

fn len16(out: &mut Vec<u8>, n: usize) {
    out.extend_from_slice(&u16::try_from(n).expect("short list").to_le_bytes());
}

/// The brief's `encode_queue(q)`; an empty queue contributes no bytes. GI
/// tint: all four values of `HostCommandQueue::gi_tint` (`[r, g, b,
/// intensity]` on main; DECISIONS "#177 KP-083 tests — queue_hash GI tint").
pub fn oracle_encode_queue(q: &HostCommandQueue, out: &mut Vec<u8>) {
    if q.is_empty() {
        return;
    }
    len16(out, q.coil_pulses.len());
    for (c, ms) in &q.coil_pulses {
        out.extend_from_slice(&c.0.to_le_bytes());
        out.extend_from_slice(&ms.to_le_bytes());
    }
    len16(out, q.coil_holds.len());
    for (c, on) in &q.coil_holds {
        out.extend_from_slice(&c.0.to_le_bytes());
        out.push(u8::from(*on));
    }
    len16(out, q.magnets.len());
    for (m, p) in &q.magnets {
        out.extend_from_slice(&m.0.to_le_bytes());
        out.extend_from_slice(&f32_bits(*p));
    }
    len16(out, q.zippers.len());
    for (f, on) in &q.zippers {
        out.extend_from_slice(&f.0.to_le_bytes());
        out.push(u8::from(*on));
    }
    len16(out, q.diverters.len());
    for (d, on) in &q.diverters {
        out.extend_from_slice(&d.0.to_le_bytes());
        out.push(u8::from(*on));
    }
    len16(out, q.ball_spawns.len());
    for (d, p) in &q.ball_spawns {
        out.extend_from_slice(&d.0.to_le_bytes());
        out.extend_from_slice(&p.0.to_le_bytes());
    }
    len16(out, q.lamps.len());
    for (l, i) in &q.lamps {
        out.extend_from_slice(&l.0.to_le_bytes());
        out.extend_from_slice(&f32_bits(*i));
    }
    match q.gi_tint {
        Some(t) => {
            out.push(1);
            for v in t {
                out.extend_from_slice(&f32_bits(v));
            }
        }
        None => out.push(0),
    }
    len16(out, q.scores.len());
    for (p, s) in &q.scores {
        out.push(*p);
        out.extend_from_slice(&s.to_le_bytes());
    }
    len16(out, q.display_scenes.len());
    for s in &q.display_scenes {
        out.extend_from_slice(&s.0.to_le_bytes());
    }
    len16(out, q.sounds.len());
    for (s, g) in &q.sounds {
        out.extend_from_slice(&s.0.to_le_bytes());
        out.extend_from_slice(&f32_bits(*g));
    }
    len16(out, q.persist_writes.len());
    for (k, v) in &q.persist_writes {
        out.extend_from_slice(&k.0.to_le_bytes());
        out.extend_from_slice(&v.to_le_bytes());
    }
}

/// FNV-1a 64 over [`oracle_encode_queue`].
pub fn oracle_queue_hash(q: &HostCommandQueue) -> u64 {
    let mut v = Vec::new();
    oracle_encode_queue(q, &mut v);
    fnv1a(&v)
}

/// One oracle digest (same shape as `pin_web::headless::TickDigest`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Digest {
    /// Tick.
    pub tick: u64,
    /// `Simulation::state_hash`.
    pub state: u64,
    /// [`oracle_ext_hash`].
    pub ext: u64,
    /// [`oracle_queue_hash`] of `last_commands`.
    pub queue: u64,
}

/// The oracle digest of `sim` now.
pub fn digest(sim: &Simulation) -> Digest {
    Digest {
        tick: sim.tick(),
        state: sim.state_hash(),
        ext: oracle_ext_hash(sim),
        queue: oracle_queue_hash(sim.last_commands()),
    }
}

/// Converts `pin_web` digests to the oracle shape.
pub fn from_web(d: &[pin_web::headless::TickDigest]) -> Vec<Digest> {
    d.iter()
        .map(|d| Digest {
            tick: d.tick,
            state: d.state_hash,
            ext: d.ext_hash,
            queue: d.queue_hash,
        })
        .collect()
}

/// The brief's text line of a digest.
pub fn line(d: &Digest) -> String {
    format!(
        "{} {:016x} {:016x} {:016x}\n",
        d.tick, d.state, d.ext, d.queue
    )
}

fn spawn(sim: &mut Simulation, s: &Spawn) {
    let name = pin_core::profiles::BUILTIN_PROFILE_NAMES[usize::from(s.profile)];
    sim.spawn_ball_on_layer(name, s.layer, s.pos, s.vel)
        .unwrap_or_else(|e| panic!("oracle spawn at tick {}: {e}", s.tick));
}

/// The oracle run: loads `zip` natively with the recording's seed and
/// returns one digest for tick 0 and one after each tick through the
/// recording's last tick (spawns of a prelude, then the recorded
/// operations or input events, before each tick).
pub fn oracle_digests(zip: &[u8], recording: &[u8], kind: Kind) -> Vec<Digest> {
    let (spawns, body) = split_prelude(recording);
    let mut out = Vec::new();
    match kind {
        Kind::Game => {
            let rec = GameRecording::from_bytes(body).expect("game recording parses");
            let mut sim = native_sim(zip, rec.seed);
            out.reserve(rec.ticks as usize + 1);
            out.push(digest(&sim));
            let (mut next, mut ns) = (0usize, 0usize);
            for t in 1..=rec.ticks {
                while ns < spawns.len() && spawns[ns].tick <= t {
                    spawn(&mut sim, &spawns[ns]);
                    ns += 1;
                }
                while let Some(&(ot, op)) = rec.ops.get(next) {
                    if ot > t {
                        break;
                    }
                    if ot == t {
                        apply_game_op(&mut sim, op).expect("recorded op applies");
                    }
                    next += 1;
                }
                sim.advance(1);
                out.push(digest(&sim));
            }
        }
        Kind::Input => {
            let rec = Recording::from_bytes(body).expect("input recording parses");
            let mut sim = native_sim(zip, rec.seed);
            out.reserve(rec.ticks as usize + 1);
            out.push(digest(&sim));
            let mut snap = *sim.snapshot();
            let mut ev = Vec::new();
            let (mut next, mut ns) = (0usize, 0usize);
            for t in 1..=rec.ticks {
                while ns < spawns.len() && spawns[ns].tick <= t {
                    spawn(&mut sim, &spawns[ns]);
                    ns += 1;
                }
                ev.clear();
                while next < rec.events.len() && rec.events[next].0 <= t {
                    if rec.events[next].0 == t {
                        ev.push(rec.events[next].1);
                    }
                    next += 1;
                }
                sim.step_1ms(t, &ev, &mut snap);
                out.push(digest(&sim));
            }
        }
    }
    out
}

/// The recording kind of `bytes` from its magic (after an optional
/// prelude).
pub fn kind_of(bytes: &[u8]) -> Kind {
    let (_, body) = split_prelude(bytes);
    if body.starts_with(b"KHZGAME\0") {
        Kind::Game
    } else if body.starts_with(b"KHZREPL\0") {
        Kind::Input
    } else {
        panic!("unknown recording magic")
    }
}

/// The last tick of a recording (after an optional prelude).
pub fn ticks_of(bytes: &[u8]) -> u64 {
    let (_, body) = split_prelude(bytes);
    match kind_of(bytes) {
        Kind::Game => GameRecording::from_bytes(body).expect("game").ticks,
        Kind::Input => Recording::from_bytes(body).expect("input").ticks,
    }
}

/// First difference of two digest lists, readable.
pub fn first_diff(want: &[Digest], got: &[Digest]) -> Option<String> {
    if want.len() != got.len() {
        let i = want.iter().zip(got).position(|(a, b)| a != b);
        return Some(format!(
            "length {} (oracle) != {} (pin_web); first differing entry {i:?}",
            want.len(),
            got.len()
        ));
    }
    want.iter().zip(got).position(|(a, b)| a != b).map(|i| {
        format!(
            "tick {i}: oracle {} pin_web {}",
            line(&want[i]).trim_end(),
            line(&got[i]).trim_end()
        )
    })
}

/// The last tick of `bytes` read as `kind` with an optional prelude, or
/// `None` when the bytes are not a well-formed recording (never panics).
pub fn try_ticks(bytes: &[u8], kind: Kind) -> Option<u64> {
    let body = if bytes.starts_with(b"KHZSPWN\0") {
        let n = u32::from_le_bytes(bytes.get(12..16)?.try_into().ok()?) as usize;
        let ver = u32::from_le_bytes(bytes.get(8..12)?.try_into().ok()?);
        if ver != 1 || n > 16 {
            return None;
        }
        let end = 16 + 36 * n;
        let h = u64::from_le_bytes(bytes.get(end..end + 8)?.try_into().ok()?);
        if h != fnv1a(&bytes[..end]) {
            return None;
        }
        &bytes[end + 8..]
    } else {
        bytes
    };
    match kind {
        Kind::Game => GameRecording::from_bytes(body).ok().map(|r| r.ticks),
        Kind::Input => Recording::from_bytes(body).ok().map(|r| r.ticks),
    }
}

// ---------------------------------------------------------------- hostile zips

/// A hostile case: name, archive bytes, the native refusal it targets.
pub type Hostile = (&'static str, Vec<u8>, fn(&pin_assets::AssetError) -> bool);

/// The hostile set (SPEC §3.5 web limits; R11): every case is refused by
/// `Vfs::from_zip_bytes(.., WEB_ZIP_LIMITS)` with the variant it targets.
pub fn hostile_set() -> Vec<Hostile> {
    let toml = b"schema_version = 1\n";
    let mut v: Vec<Hostile> = Vec::new();

    let mut z = ZipBuilder::new();
    z.stored("table.toml", toml);
    add_synth(&mut z, "big.bin", pin_web::loader::MAX_FILE_SIZE + 1, 1);
    v.push((
        "file_over_32mib",
        z.finish(),
        |e| matches!(e, pin_assets::AssetError::TooLarge { size, .. } if *size == (32 << 20) + 1),
    ));

    let mut z = ZipBuilder::new();
    for i in 0..10_001 {
        z.stored(&format!("e/{i:05}"), b"x");
    }
    v.push(("entries_10001", z.finish(), |e| {
        matches!(e, pin_assets::AssetError::TooManyEntries(_))
    }));

    let mut z = ZipBuilder::new();
    add_synth(&mut z, "bomb.bin", 2 * (1u64 << 20), 2);
    v.push((
        "ratio_over_100",
        z.finish(),
        |e| matches!(e, pin_assets::AssetError::CompressionRatio { ratio, .. } if *ratio > 100),
    ));

    let mut z = ZipBuilder::new();
    for i in 0..3 {
        add_synth(&mut z, &format!("part{i}.bin"), 24 * (1u64 << 20), 1);
    }
    v.push((
        "total_over_64mib",
        z.finish(),
        |e| matches!(e, pin_assets::AssetError::TotalTooLarge(n) if *n > 64 << 20),
    ));

    for (name, entry) in [
        ("dotdot", "../escape.txt"),
        ("dotdot_inner", "a/../../escape.txt"),
        ("dotdot_backslash", "..\\escape.txt"),
    ] {
        let mut z = ZipBuilder::new();
        z.stored("table.toml", toml).stored(entry, b"x");
        v.push((name, z.finish(), |e| {
            matches!(e, pin_assets::AssetError::PathTraversal(_))
        }));
    }
    for (name, entry) in [
        ("absolute", "/etc/escape.txt"),
        ("absolute_drive", "C:\\escape.txt"),
        ("absolute_unc", "\\\\server\\share\\x"),
    ] {
        let mut z = ZipBuilder::new();
        z.stored("table.toml", toml).stored(entry, b"x");
        v.push((name, z.finish(), |e| {
            matches!(e, pin_assets::AssetError::AbsolutePath(_))
        }));
    }

    let mut z = ZipBuilder::new();
    let target = b"../../etc/passwd";
    z.stored("table.toml", toml).raw(
        "link",
        STORED,
        crc32(target),
        target,
        target.len() as u32,
        ATTR_SYMLINK,
    );
    v.push(("symlink", z.finish(), |e| {
        matches!(e, pin_assets::AssetError::Symlink(_))
    }));

    let mut z = ZipBuilder::new();
    z.stored("table.toml", toml).stored("table.toml", toml);
    v.push(("duplicate", z.finish(), |e| {
        matches!(e, pin_assets::AssetError::DuplicateEntry(_))
    }));

    v.push(("empty_file", Vec::new(), |e| {
        matches!(e, pin_assets::AssetError::Zip(_))
    }));

    let mut rng = 0x853c_49e6_748f_ea9bu64;
    let random: Vec<u8> = (0..4096)
        .map(|_| {
            rng = rng
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (rng >> 33) as u8
        })
        .collect();
    v.push(("random_bytes", random, |_| true));

    let valid = &bundle("apex_circuit", Rules::Lua).zip;
    v.push((
        "truncated_bundle",
        valid[..valid.len() / 2].to_vec(),
        |_| true,
    ));
    v
}

#[cfg(test)]
mod cache_tests {
    use super::*;

    /// REQ-WEB-002: a restored directory skeleton must not block publication.
    #[test]
    fn restored_tree_is_repaired_once_and_stamps_stay_isolated() -> io::Result<()> {
        let base = scratch("restored");
        let out = base.join("demo-a");
        fs::create_dir_all(out.join("display"))?;
        let built = cached_bundle(&base, "demo", "a", |tmp| {
            fs::write(tmp.join("table.toml"), "a")
        })?;
        assert_eq!(built, out);
        assert!(!out.join("display").try_exists()?);
        let next = cached_bundle(&base, "demo", "b", |tmp| {
            fs::write(tmp.join("table.toml"), "b")
        })?;
        assert_eq!(fs::read_to_string(next.join("table.toml"))?, "b");
        let reused = cached_bundle(&base, "demo", "a", |_| panic!("rebuilt valid kit"))?;
        assert_eq!(fs::read_to_string(reused.join("table.toml"))?, "a");
        fs::remove_dir_all(base)
    }

    /// REQ-WEB-002: competing builders must all observe one complete kit.
    #[test]
    fn concurrent_misses_publish_once() -> io::Result<()> {
        let base = scratch("builders");
        let start = std::sync::Barrier::new(4);
        let builds = AtomicU64::new(0);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    start.wait();
                    let dir = cached_bundle(&base, "demo", "a", |tmp| {
                        builds.fetch_add(1, Ordering::Relaxed);
                        fs::write(tmp.join("table.toml"), "a")?;
                        fs::write(tmp.join("asset"), "complete")
                    })
                    .unwrap();
                    assert_eq!(fs::read_to_string(dir.join("asset")).unwrap(), "complete");
                });
            }
        });
        assert_eq!(builds.load(Ordering::Relaxed), 1);
        fs::remove_dir_all(base)
    }

    /// REQ-WEB-002: neither a failed build nor a missing marker may publish.
    #[test]
    fn failed_builds_leave_destinations_untouched() -> io::Result<()> {
        let base = scratch("failed");
        let valid = cached_bundle(&base, "demo", "a", |tmp| {
            fs::write(tmp.join("table.toml"), "a")
        })?;
        let old = base.join("demo-b/display");
        fs::create_dir_all(&old)?;
        assert!(
            cached_bundle(&base, "demo", "b", |tmp| {
                fs::write(tmp.join("table.toml"), "partial")?;
                Err(io::Error::other("failed build"))
            })
            .is_err()
        );
        assert!(old.is_dir());
        assert!(!base.join("demo-b/table.toml").try_exists()?);
        assert!(cached_bundle(&base, "demo", "c", |_| Ok(())).is_err());
        assert!(!base.join("demo-c").try_exists()?);
        let bad_marker = base.join("demo-d/table.toml");
        fs::create_dir_all(&bad_marker)?;
        assert!(cached_bundle(&base, "demo", "d", |_| panic!("unexpected rebuild")).is_err());
        assert!(bad_marker.is_dir());
        assert_eq!(fs::read_to_string(valid.join("table.toml"))?, "a");
        fs::remove_dir_all(base)
    }
}
