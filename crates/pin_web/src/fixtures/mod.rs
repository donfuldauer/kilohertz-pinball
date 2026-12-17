//! Native-only fixture builder (REQ-WEB-002, REQ-WEB-003): the included
//! tables' bundle zips, the CI fixture's zip and the replay recordings,
//! for the tests and the `pin_web_fixtures` binary (which writes what the
//! Node parity check reads).
//!
//! * Bundles are built from `tables/<name>/` the way each table's
//!   `build.sh` does (Apex Circuit and Sky Deck: `pin_tablegen::layout::generate_from_dir`
//!   and `write_bundle`, the copied files and layout-aware art; Feature
//!   Lab: `pin_tablegen::backbox::build_from_hd`), plus the committed
//!   `rules.wasm`; the Wasm variant rewrites `table.toml`'s
//!   `script_entry` to `rules.wasm`. They are zipped (stored, sorted
//!   paths) and never committed: the repository already builds them in
//!   tests.
//! * Recordings: `bot60` (60 000 ticks of autoplay bot games,
//!   `GameRecording`), `pat60` (60 000 ticks of a fixed input pattern,
//!   input `Recording`), `mb8` (8 balls spawned before tick 1 through a
//!   [`SpawnPrelude`], then 20 000 ticks of the pattern), the CI fixture's
//!   10 000-tick pattern (exactly `pin_sim --ticks 10000
//!   --record-inputs`'s recording) and the 600 000-tick soak (generated,
//!   never committed).
#![forbid(unsafe_code)]

use pin_core::input::{CabinetInput, InputEvent};
use pin_core::sim::TICK_NS;
use pin_sim::autoplay::{Bot, SkillLevel, SoakConfig, TableInfo, bot_seed, game_seed};
use pin_sim::replay::{GameOp, GameOpSink, GameRecording, Recording};
use pin_sim::{DEFAULT_SEED, SimConfig};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::engine::RulesKind;
use crate::headless::{Spawn, SpawnPrelude};
use crate::loader::load_bundle_with;

/// The included tables.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Table {
    /// `tables/apex_circuit`.
    ApexCircuit,
    /// `tables/sky_deck`.
    SkyDeck,
    /// `tables/feature_lab`.
    FeatureLab,
}

impl Table {
    /// The three tables, in fixture order.
    pub const ALL: [Table; 3] = [Table::ApexCircuit, Table::SkyDeck, Table::FeatureLab];

    /// The directory name under `tables/`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Table::ApexCircuit => "apex_circuit",
            Table::SkyDeck => "sky_deck",
            Table::FeatureLab => "feature_lab",
        }
    }

    /// `tables/<name>`.
    #[must_use]
    pub fn src(self) -> PathBuf {
        repo_root().join("tables").join(self.name())
    }
}

/// The repository root (two levels above this crate).
#[must_use]
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// `crates/pin_web/tests/fixtures`.
#[must_use]
pub fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// The CI replay fixture (`crates/pin_sim/tests/fixtures/replay_table`).
#[must_use]
pub fn replay_table_dir() -> PathBuf {
    repo_root().join("crates/pin_sim/tests/fixtures/replay_table")
}

/// A fresh scratch directory under the system temp dir.
///
/// # Errors
/// An I/O message.
pub fn scratch(tag: &str) -> Result<PathBuf, String> {
    static N: AtomicU64 = AtomicU64::new(0);
    let p = std::env::temp_dir().join(format!(
        "pin_web_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    Ok(p)
}

fn copy(from: &Path, to: &Path) -> Result<(), String> {
    if let Some(p) = to.parent() {
        std::fs::create_dir_all(p).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    std::fs::copy(from, to)
        .map(|_| ())
        .map_err(|e| format!("copy {}: {e}", from.display()))
}

/// Builds `table`'s bundle folder into `out` the way its `build.sh` does,
/// with the committed `rules.wasm`.
///
/// # Errors
/// A message naming the failing step.
pub fn build_table_dir(table: Table, out: &Path) -> Result<(), String> {
    let src = table.src();
    match table {
        Table::FeatureLab => {
            pin_tablegen::backbox::build_from_hd(&src, out)?;
        }
        Table::ApexCircuit | Table::SkyDeck => {
            let read =
                |f: &str| std::fs::read_to_string(src.join(f)).map_err(|e| format!("{f}: {e}"));
            let layout = pin_tablegen::layout::parse_layout(&read("layout.toml")?)
                .map_err(|e| format!("layout.toml: {e}"))?;
            let base = pin_core::schema::table::TableManifest::from_toml_str(&read("table.toml")?)
                .map_err(|e| format!("table.toml: {e}"))?;
            let generated = pin_tablegen::layout::generate_from_dir(&layout, &base, &src, true)
                .map_err(|e| format!("pin_tablegen: {e}"))?;
            pin_tablegen::write_bundle(&generated, out)
                .map_err(|e| format!("write bundle: {e}"))?;
            for f in [
                "rules.lua",
                "backglass.toml",
                "layout.toml",
                "glass.toml",
                "cabinet.toml",
            ] {
                copy(&src.join(f), &out.join(f))?;
            }
            if table == Table::SkyDeck {
                copy(&src.join("action.toml"), &out.join("action.toml"))?;
            }
            let mut scenes: Vec<PathBuf> = std::fs::read_dir(src.join("display"))
                .map_err(|e| format!("display: {e}"))?
                .filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "toml"))
                .collect();
            scenes.sort();
            for p in scenes {
                let name = p.file_name().ok_or("display entry")?;
                copy(&p, &out.join("display").join(name))?;
            }
            let theme = base.effective_theme();
            let meta = pin_assetgen::TableMeta {
                title: theme.title,
                palette: theme.palette,
                seed: 0,
            };
            pin_assetgen::generate_kit_for_layout_hd(&meta, &layout, &base, out)
                .map_err(|e| format!("layout art: {e}"))?;
        }
    }
    copy(&src.join("rules.wasm"), &out.join("rules.wasm"))
}

/// Rewrites the one `script_entry` line of a `table.toml` text.
///
/// # Errors
/// When the text does not have exactly one such line.
pub fn rewrite_script_entry(table_toml: &str, entry: &str) -> Result<String, String> {
    let mut n = 0;
    let mut out = String::with_capacity(table_toml.len() + 8);
    for line in table_toml.split_inclusive('\n') {
        let key = line.trim_start();
        if key.starts_with("script_entry") && key[12..].trim_start().starts_with('=') {
            n += 1;
            out.push_str(&format!("script_entry = \"{entry}\""));
            if line.ends_with('\n') {
                out.push('\n');
            }
        } else {
            out.push_str(line);
        }
    }
    if n == 1 {
        Ok(out)
    } else {
        Err(format!(
            "table.toml has {n} script_entry lines (expected 1)"
        ))
    }
}

fn walk(dir: &Path, rel: &str, out: &mut Vec<(String, PathBuf)>) -> Result<(), String> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(Result::ok)
        .collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        let path = e.path();
        let r = if rel.is_empty() {
            name
        } else {
            format!("{rel}/{name}")
        };
        if path.is_dir() {
            walk(&path, &r, out)?;
        } else {
            out.push((r, path));
        }
    }
    Ok(())
}

/// A stored (uncompressed) zip of every file under `dir`, paths relative
/// and sorted, fixed timestamps: the same bytes for the same files.
///
/// # Errors
/// An I/O message.
pub fn zip_dir(dir: &Path) -> Result<Vec<u8>, String> {
    let mut files = Vec::new();
    walk(dir, "", &mut files)?;
    let mut out: Vec<u8> = Vec::new();
    let mut central: Vec<u8> = Vec::new();
    for (name, path) in &files {
        let data = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let crc = crc32fast::hash(&data);
        let offset = u32::try_from(out.len()).map_err(|_| "zip over 4 GiB")?;
        let len = u32::try_from(data.len()).map_err(|_| "file over 4 GiB")?;
        let nlen = u16::try_from(name.len()).map_err(|_| "name too long")?;
        let common = |b: &mut Vec<u8>| {
            b.extend_from_slice(&20u16.to_le_bytes()); // version needed
            b.extend_from_slice(&0u16.to_le_bytes()); // flags
            b.extend_from_slice(&0u16.to_le_bytes()); // stored
            b.extend_from_slice(&0u16.to_le_bytes()); // time
            b.extend_from_slice(&0x21u16.to_le_bytes()); // date 1980-01-01
            b.extend_from_slice(&crc.to_le_bytes());
            b.extend_from_slice(&len.to_le_bytes());
            b.extend_from_slice(&len.to_le_bytes());
            b.extend_from_slice(&nlen.to_le_bytes());
            b.extend_from_slice(&0u16.to_le_bytes()); // extra
        };
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        common(&mut out);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&data);
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // made by
        common(&mut central);
        central.extend_from_slice(&0u16.to_le_bytes()); // comment
        central.extend_from_slice(&0u16.to_le_bytes()); // disk
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let cd_offset = u32::try_from(out.len()).map_err(|_| "zip over 4 GiB")?;
    let cd_size = u32::try_from(central.len()).map_err(|_| "directory over 4 GiB")?;
    let n = u16::try_from(files.len()).map_err(|_| "too many files")?;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    Ok(out)
}

/// A built table: its folder (for `TableInfo`) and both bundle zips.
#[derive(Clone, Debug)]
pub struct BuiltTable {
    /// The table.
    pub table: Table,
    /// The Lua bundle folder.
    pub dir: PathBuf,
    /// The bundle with `script_entry = "rules.lua"`.
    pub lua_zip: Vec<u8>,
    /// The bundle with `script_entry = "rules.wasm"`.
    pub wasm_zip: Vec<u8>,
}

impl BuiltTable {
    /// The zip for `kind`.
    #[must_use]
    pub fn zip(&self, kind: RulesKind) -> &[u8] {
        match kind {
            RulesKind::Lua => &self.lua_zip,
            RulesKind::Wasm => &self.wasm_zip,
        }
    }
}

/// Builds `table` into a scratch folder and zips its Lua and Wasm bundles.
///
/// # Errors
/// A message naming the failing step.
pub fn build_table(table: Table) -> Result<BuiltTable, String> {
    let dir = scratch(table.name())?;
    build_table_dir(table, &dir)?;
    let lua_zip = zip_dir(&dir)?;
    let wasm_dir = scratch(&format!("{}_wasm", table.name()))?;
    build_table_dir(table, &wasm_dir)?;
    let toml = std::fs::read_to_string(wasm_dir.join("table.toml")).map_err(|e| e.to_string())?;
    std::fs::write(
        wasm_dir.join("table.toml"),
        rewrite_script_entry(&toml, "rules.wasm")?,
    )
    .map_err(|e| e.to_string())?;
    let wasm_zip = zip_dir(&wasm_dir)?;
    let _ = std::fs::remove_dir_all(&wasm_dir);
    Ok(BuiltTable {
        table,
        dir,
        lua_zip,
        wasm_zip,
    })
}

/// The CI replay fixture as a zip.
///
/// # Errors
/// An I/O message.
pub fn replay_table_zip() -> Result<Vec<u8>, String> {
    zip_dir(&replay_table_dir())
}

/// The table hash `zip` loads with (Lua), or an error text.
///
/// # Errors
/// The load error's text.
pub fn table_hash(zip: &[u8]) -> Result<u64, String> {
    load_bundle_with(zip.to_vec(), SimConfig::default())
        .map(|e| e.sim().table_hash())
        .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Recordings.

/// Ticks of the `bot60` and `pat60` fixtures.
pub const FIXTURE_TICKS: u64 = 60_000;
/// Ticks of the `mb8` fixture.
pub const MB8_TICKS: u64 = 20_000;
/// Balls the `mb8` fixture spawns.
pub const MB8_BALLS: usize = 8;
/// Ticks of the CI fixture's recording (the `replay-hash` job's).
pub const CI_TICKS: u64 = 10_000;
/// Ticks of the soak.
pub const SOAK_TICKS: u64 = 600_000;
/// Seed of the bot fixtures (`game_seed(BOT_SEED, g)` per game).
pub const BOT_SEED: u64 = 0x0177_0083;

/// `pin_sim --ticks`'s built-in input pattern for `tick`, plus (with
/// `launch`) a 300 ms launch press every 5 s from tick 2000, so served
/// balls enter play.
pub fn pattern_events(tick: u64, launch: bool, out: &mut Vec<InputEvent>) {
    pin_sim::cli::pattern_events(tick, out);
    if launch {
        let ts = tick.saturating_sub(1) * TICK_NS + TICK_NS / 2;
        match tick % 5000 {
            2000 => out.push(InputEvent::button(ts, CabinetInput::Launch, true)),
            2300 => out.push(InputEvent::button(ts, CabinetInput::Launch, false)),
            _ => {}
        }
    }
}

/// An input [`Recording`] of `ticks` ticks of [`pattern_events`], built
/// directly (the events depend on the tick only).
#[must_use]
pub fn pattern_recording(seed: u64, table_hash: u64, ticks: u64, launch: bool) -> Recording {
    let mut rec = Recording::new(seed, table_hash);
    rec.ticks = ticks;
    let mut ev = Vec::new();
    for t in 1..=ticks {
        ev.clear();
        pattern_events(t, launch, &mut ev);
        rec.events.extend(ev.iter().map(|e| (t, *e)));
    }
    rec
}

/// The CI fixture's recording: what `pin_sim <replay_table> --ticks 10000
/// --record-inputs` writes (default seed, the pattern without launch).
#[must_use]
pub fn ci_recording(table_hash: u64) -> Recording {
    pattern_recording(DEFAULT_SEED, table_hash, CI_TICKS, false)
}

/// The `mb8` spawns: a 4 x 2 grid over the upper playfield (table frame,
/// m), 2 mm above resting height, rolling down.
#[must_use]
pub fn mb8_prelude() -> SpawnPrelude {
    let spawns = (0..MB8_BALLS)
        .map(|i| {
            let (col, row) = ((i % 4) as f32, (i / 4) as f32);
            Spawn {
                tick: 1,
                profile: 0,
                layer: 0,
                position_m: [0.12 + 0.09 * col, 0.62 + 0.07 * row, 0.0155],
                velocity_m_s: [0.15 * (col - 1.5), -0.4, 0.0],
            }
        })
        .collect();
    SpawnPrelude { spawns }
}

/// The `mb8` bytes: [`mb8_prelude`] followed by a [`MB8_TICKS`]-tick
/// pattern (with launch) input recording.
#[must_use]
pub fn mb8_bytes(seed: u64, table_hash: u64) -> Vec<u8> {
    let mut b = mb8_prelude().to_bytes();
    b.extend_from_slice(&pattern_recording(seed, table_hash, MB8_TICKS, true).to_bytes());
    b
}

/// The soak: [`SOAK_TICKS`] ticks of the pattern with launch.
#[must_use]
pub fn soak_recording(table_hash: u64) -> Recording {
    pattern_recording(DEFAULT_SEED, table_hash, SOAK_TICKS, true)
}

struct Sink<'a>(&'a mut GameRecording);

impl GameOpSink for Sink<'_> {
    fn op(&mut self, tick: u64, op: GameOp) {
        self.0.ops.push((tick, op));
    }
}

/// Records `ticks` ticks of autoplay bot games (Standard skill) on `t`'s
/// Lua bundle through the web loader: game 5 of [`BOT_SEED`], then a new
/// bot (next game seed) whenever a game ends (5 s without a ball after one
/// was seen, or 10 s without any ball), so the recording spans games.
///
/// # Errors
/// Load failures.
pub fn bot_recording(t: &BuiltTable, ticks: u64) -> Result<GameRecording, String> {
    let info = TableInfo::load(&t.dir).map_err(|e| e.to_string())?;
    let soak = SoakConfig::default();
    // The first shared start with at least as many operations on each
    // table as before the contact changes. Keep the seed, skill and
    // 60-second duration. Game zero now yields just 796 bytes on Apex.
    const FIRST_GAME: u32 = 5;
    let sim_seed = game_seed(BOT_SEED, FIRST_GAME);
    let mut engine = load_bundle_with(
        t.lua_zip.clone(),
        SimConfig {
            seed: sim_seed,
            ..SimConfig::default()
        },
    )
    .map_err(|e| e.to_string())?;
    let sim = engine.sim_mut();
    let mut game = GameRecording::new(sim_seed, sim.table_hash());
    game.ticks = ticks;
    let new_bot = |g: u32| {
        Bot::new(bot_seed(game_seed(BOT_SEED, g)), SkillLevel::Standard)
            .with_table(&info)
            .with_config(soak.bot)
    };
    let mut g = FIRST_GAME;
    let mut bot = new_bot(g);
    let (mut idle, mut bot_start) = (0u64, 0u64);
    while sim.tick() < ticks {
        bot.tick_recorded(sim, &mut Sink(&mut game));
        sim.advance(1);
        idle = if sim.balls_in_play() == 0 {
            idle + 1
        } else {
            0
        };
        let over = bot.seen_ball() && idle >= soak.idle_end_ticks;
        let no_ball = !bot.seen_ball()
            && sim.balls_in_play() == 0
            && sim.tick() - bot_start >= soak.start_timeout_ticks;
        if over || no_ball {
            g += 1;
            bot = new_bot(g);
            idle = 0;
            bot_start = sim.tick();
        }
    }
    Ok(game)
}

/// The committed recordings of `t` (`bot60`, `pat60`, `mb8`): name, bytes,
/// kind.
///
/// # Errors
/// Load failures.
pub fn table_recordings(
    t: &BuiltTable,
) -> Result<Vec<(String, Vec<u8>, crate::RecordingKind)>, String> {
    let hash = table_hash(&t.lua_zip)?;
    let n = t.table.name();
    let bot = bot_recording(t, FIXTURE_TICKS)?;
    let pat = pattern_recording(DEFAULT_SEED, hash, FIXTURE_TICKS, true);
    Ok(vec![
        (
            format!("{n}_bot60"),
            bot.to_bytes(),
            crate::RecordingKind::Game,
        ),
        (
            format!("{n}_pat60"),
            pat.to_bytes(),
            crate::RecordingKind::Input,
        ),
        (
            format!("{n}_mb8"),
            mb8_bytes(DEFAULT_SEED, hash),
            crate::RecordingKind::Input,
        ),
    ])
}

/// The committed recording `name` (`tests/fixtures/recordings/<name>.khzrec`).
///
/// # Errors
/// An I/O message.
pub fn committed_recording(name: &str) -> Result<Vec<u8>, String> {
    let p = fixtures_dir()
        .join("recordings")
        .join(format!("{name}.khzrec"));
    std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))
}

/// The recording kind of a fixture name (`*_bot60` → game, else input).
#[must_use]
pub fn kind_of_fixture(name: &str) -> crate::RecordingKind {
    if name.ends_with("_bot60") {
        crate::RecordingKind::Game
    } else {
        crate::RecordingKind::Input
    }
}

/// Compact golden of a digest text: tick count, final line and the FNV-1a
/// 64 of the whole text (`ticks=<n>\nlast=<line>\nfnv=<16 hex>\n`).
#[must_use]
pub fn compact_golden(text: &str) -> String {
    let n = text.lines().count();
    let last = text.lines().last().unwrap_or("");
    format!(
        "ticks={}\nlast={last}\nfnv={:016x}\n",
        n.saturating_sub(1),
        pin_sim::hash::fnv1a64(text.as_bytes())
    )
}

/// One parity case of the Node check: name, bundle file, recording file,
/// kind (written to `cases.txt` by [`write_node_fixtures`]).
pub type Case = (String, String, String, crate::RecordingKind);

/// Writes what the Node parity check reads into `out`: `bundles/*.zip`
/// (three tables x Lua and Wasm, and the CI fixture), `recordings/*.khzrec`
/// (the nine committed fixtures, the CI fixture's and the soak), and
/// `cases.txt`, one `<name> <bundle> <recording> <game|input>` line per
/// case (20: the nine table fixtures with both backends, the CI fixture
/// and the soak with Lua).
///
/// # Errors
/// Build or I/O failures.
pub fn write_node_fixtures(out: &Path) -> Result<Vec<Case>, String> {
    let w = |p: PathBuf, b: &[u8]| -> Result<(), String> {
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        std::fs::write(&p, b).map_err(|e| format!("{}: {e}", p.display()))
    };
    let mut cases: Vec<Case> = Vec::new();
    let mut apex_hash = 0;
    for t in Table::ALL {
        let b = build_table(t)?;
        let n = t.name();
        w(out.join(format!("bundles/{n}_lua.zip")), &b.lua_zip)?;
        w(out.join(format!("bundles/{n}_wasm.zip")), &b.wasm_zip)?;
        if t == Table::ApexCircuit {
            apex_hash = table_hash(&b.lua_zip)?;
        }
        for rec in ["bot60", "pat60", "mb8"] {
            let name = format!("{n}_{rec}");
            w(
                out.join(format!("recordings/{name}.khzrec")),
                &committed_recording(&name)?,
            )?;
            for backend in ["lua", "wasm"] {
                cases.push((
                    format!("{name}_{backend}"),
                    format!("bundles/{n}_{backend}.zip"),
                    format!("recordings/{name}.khzrec"),
                    kind_of_fixture(&name),
                ));
            }
        }
        let _ = std::fs::remove_dir_all(&b.dir);
    }
    let ci = replay_table_zip()?;
    w(out.join("bundles/replay_table_lua.zip"), &ci)?;
    w(
        out.join("recordings/replay_table.khzrec"),
        &ci_recording(table_hash(&ci)?).to_bytes(),
    )?;
    cases.push((
        "replay_table_lua".into(),
        "bundles/replay_table_lua.zip".into(),
        "recordings/replay_table.khzrec".into(),
        crate::RecordingKind::Input,
    ));
    w(
        out.join("recordings/apex_circuit_soak.khzrec"),
        &soak_recording(apex_hash).to_bytes(),
    )?;
    cases.push((
        "apex_circuit_soak_lua".into(),
        "bundles/apex_circuit_lua.zip".into(),
        "recordings/apex_circuit_soak.khzrec".into(),
        crate::RecordingKind::Input,
    ));
    let mut text = String::new();
    for (name, bundle, rec, kind) in &cases {
        text.push_str(&format!("{name} {bundle} {rec} {}\n", kind.name()));
    }
    w(out.join("cases.txt"), text.as_bytes())?;
    Ok(cases)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrite_script_entry_exactly_one() {
        let t = "[meta]\nscript_entry = \"rules.lua\"\nx = 1\n";
        assert_eq!(
            rewrite_script_entry(t, "rules.wasm").unwrap(),
            "[meta]\nscript_entry = \"rules.wasm\"\nx = 1\n"
        );
        assert!(rewrite_script_entry("x = 1\n", "a").is_err());
        assert!(rewrite_script_entry("script_entry=1\nscript_entry=2", "a").is_err());
    }

    #[test]
    fn compact_golden_format() {
        let g = compact_golden("0 a\n1 b\n");
        assert!(g.starts_with("ticks=1\nlast=1 b\nfnv="), "{g}");
        assert_eq!(kind_of_fixture("x_bot60"), crate::RecordingKind::Game);
        assert_eq!(kind_of_fixture("x_mb8"), crate::RecordingKind::Input);
        use pin_core::schema::parts::parse_color;
        assert!(parse_color("#zz0000").is_none());
        assert_eq!(parse_color("#0a0b0c").unwrap(), [10, 11, 12]);
    }

    #[test]
    fn pattern_recording_has_launch_presses() {
        let r = pattern_recording(1, 2, 5000, true);
        assert_eq!(r.ticks, 5000);
        assert_eq!(r.events_on(2000).len(), 1);
        let r2 = pattern_recording(1, 2, 5000, false);
        assert!(r2.events_on(2000).is_empty());
        assert_eq!(r.events_on(20).len(), 1, "start press");
        assert_eq!(mb8_prelude().spawns.len(), MB8_BALLS);
    }
}
