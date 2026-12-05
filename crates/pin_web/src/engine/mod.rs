//! The web engine (D43, REQ-WEB-001, REQ-WEB-003): a loaded table with its
//! rules backend, the panic hook and (wasm32 only) the module's global
//! allocator and exports.
//!
//! [`Engine::from_vfs`] runs `Simulation::load_from_vfs_with_script` with a
//! factory that picks the backend from the extension of `script_entry`
//! ([`rules_backend`]): `.lua` → the vendored Lua 5.4
//! (`LuaScriptBackend`, feature `lua`), `.wasm` / `.wat` → the instrumented
//! module in wasmi (`WasmiBackend`, feature `wasmi`). The same code runs
//! natively (the headless runner and the tests) and in the module.
//!
//! The simulation is boxed right after the load (about 61 KB): the engine
//! keeps it on the heap, never on the wasm32 shadow stack.
#![deny(unsafe_code)]

#[cfg(target_arch = "wasm32")]
pub mod alloc;
#[cfg(target_arch = "wasm32")]
pub mod exports;

use pin_assets::Vfs;
use pin_core::{HostCtx, ScriptError, SwitchEdge, SwitchId, TableScriptBackend};
use pin_script::NameTables;
use pin_sim::{ExternalScript, SimConfig, SimError, Simulation};
use std::path::Path;

/// Which rules backend a table runs.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RulesKind {
    /// Lua 5.4 (`.lua`).
    Lua,
    /// The instrumented Wasm module in wasmi (`.wasm`, `.wat`).
    Wasm,
}

impl RulesKind {
    /// The backend named by `script_entry`'s extension (case-insensitive),
    /// or `None` for any other extension.
    #[must_use]
    pub fn of_entry(script_entry: &str) -> Option<RulesKind> {
        let ext = Path::new(script_entry)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        match ext.as_deref() {
            Some("lua") => Some(RulesKind::Lua),
            Some("wasm" | "wat") => Some(RulesKind::Wasm),
            _ => None,
        }
    }

    /// `lua` or `wasm`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            RulesKind::Lua => "lua",
            RulesKind::Wasm => "wasm",
        }
    }
}

/// The rules backend of the web engine, as the simulation's
/// [`ExternalScript`]. Every call is forwarded unchanged; the Lua VM's
/// allocations are exempt from the allocation guard exactly as
/// `pin_sim`'s built-in Lua backend (its capped arena, R4), Wasm calls are
/// not.
#[derive(Debug)]
pub enum RulesBackend {
    /// The vendored Lua 5.4.
    #[cfg(feature = "lua")]
    Lua(Box<pin_script::lua::LuaScriptBackend>),
    /// The instrumented module in wasmi.
    #[cfg(feature = "wasmi")]
    Wasm(Box<pin_script::wasm::wasmi::WasmiBackend>),
}

impl RulesBackend {
    /// The backend's kind.
    #[must_use]
    pub fn kind(&self) -> RulesKind {
        match *self {
            #[cfg(feature = "lua")]
            RulesBackend::Lua(_) => RulesKind::Lua,
            #[cfg(feature = "wasmi")]
            RulesBackend::Wasm(_) => RulesKind::Wasm,
        }
    }

    fn inner(&mut self) -> &mut dyn TableScriptBackend {
        match *self {
            #[cfg(feature = "lua")]
            RulesBackend::Lua(ref mut b) => b.as_mut(),
            #[cfg(feature = "wasmi")]
            RulesBackend::Wasm(ref mut b) => b.as_mut(),
        }
    }
}

impl TableScriptBackend for RulesBackend {
    fn on_init(&mut self, ctx: &mut HostCtx) {
        self.inner().on_init(ctx);
    }

    fn on_tick(&mut self, ctx: &mut HostCtx) {
        self.inner().on_tick(ctx);
    }

    fn on_switch_edge(&mut self, switch: SwitchId, edge: SwitchEdge, ctx: &mut HostCtx) {
        self.inner().on_switch_edge(switch, edge, ctx);
    }

    fn apply_reload(&mut self, source: &[u8]) -> Result<(), ScriptError> {
        self.inner().apply_reload(source)
    }
}

impl ExternalScript for RulesBackend {
    fn overflow_count(&self) -> u32 {
        match *self {
            #[cfg(feature = "lua")]
            RulesBackend::Lua(ref b) => b.overflow_count(),
            #[cfg(feature = "wasmi")]
            RulesBackend::Wasm(ref b) => b.overflow_count(),
        }
    }

    fn is_faulted(&self) -> bool {
        match *self {
            #[cfg(feature = "lua")]
            RulesBackend::Lua(ref b) => b.is_faulted(),
            #[cfg(feature = "wasmi")]
            RulesBackend::Wasm(ref b) => b.is_faulted(),
        }
    }

    fn fault_count(&self) -> u32 {
        match *self {
            #[cfg(feature = "lua")]
            RulesBackend::Lua(ref b) => b.fault_count(),
            #[cfg(feature = "wasmi")]
            RulesBackend::Wasm(ref b) => b.fault_count(),
        }
    }

    fn last_error(&self) -> Option<&ScriptError> {
        match *self {
            #[cfg(feature = "lua")]
            RulesBackend::Lua(ref b) => b.last_error(),
            #[cfg(feature = "wasmi")]
            RulesBackend::Wasm(ref b) => b.last_error(),
        }
    }

    fn alloc_exempt(&self) -> bool {
        self.kind() == RulesKind::Lua
    }
}

/// The error for a known backend whose feature is off in this build.
#[cfg(not(all(feature = "lua", feature = "wasmi")))]
fn not_built_in(script_entry: &str, backend: &str, feature: &str) -> ScriptError {
    ScriptError::UnsupportedBackend(format!(
        "{script_entry}: the {backend} rules backend is not built into this web engine \
         (pin_web feature `{feature}` is off)"
    ))
}

/// The binary of a rules module: Wasm binary bytes unchanged, WAT text
/// converted with the `wat` crate exactly as the native pre-scan does
/// (`pin_script::wasm::precheck` with its `wasmtime` feature): at most
/// `MAX_WAT_BYTES` of text, the parse error truncated to
/// `MAX_ERROR_BYTES`, the binary at most `MAX_MODULE_BYTES`. The web build
/// of `pin_script` has no `wat`, so this keeps a `.wat` entry and the WAT
/// corpus cases native-equal in the module.
///
/// # Errors
/// [`ScriptError::Load`] with the native texts.
#[cfg(feature = "wasmi")]
pub fn wasm_binary(bytes: &[u8]) -> Result<std::borrow::Cow<'_, [u8]>, ScriptError> {
    use pin_script::wasm::{MAX_ERROR_BYTES, MAX_MODULE_BYTES, MAX_WAT_BYTES};
    if bytes.starts_with(b"\0asm") {
        return Ok(std::borrow::Cow::Borrowed(bytes));
    }
    if bytes.len() > MAX_WAT_BYTES {
        return Err(ScriptError::Load(format!(
            "module is {} bytes (at most {MAX_WAT_BYTES} bytes of WAT text)",
            bytes.len()
        )));
    }
    let bin = wat::parse_bytes(bytes)
        .map_err(|e| ScriptError::Load(truncated(&e.to_string(), MAX_ERROR_BYTES)))?
        .into_owned();
    if bin.len() > MAX_MODULE_BYTES {
        return Err(ScriptError::Load(format!(
            "module compiles to {} bytes of binary (at most {MAX_MODULE_BYTES})",
            bin.len()
        )));
    }
    Ok(std::borrow::Cow::Owned(bin))
}

/// At most `max` bytes of `s`, cut at a char boundary and ending in `…`
/// (the native pre-scan's truncation).
#[cfg(feature = "wasmi")]
fn truncated(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let mut end = max - '…'.len_utf8();
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

/// Builds the rules backend for `script_entry` (its extension picks it,
/// see [`RulesKind::of_entry`]) from the entry's bytes, the table's name
/// tables and `cfg`'s limits (`cfg.lua` / `cfg.wasm`). A `.wat` entry is
/// converted to binary first.
///
/// # Errors
/// The backend's load error; [`ScriptError::UnsupportedBackend`] for an
/// unknown extension or for a backend this build does not include (the
/// text names the missing backend and feature).
pub fn rules_backend(
    script_entry: &str,
    source: &[u8],
    names: &NameTables,
    cfg: &SimConfig,
) -> Result<RulesBackend, ScriptError> {
    #[cfg(not(all(feature = "lua", feature = "wasmi")))]
    let _ = (source, names, cfg);
    match RulesKind::of_entry(script_entry) {
        #[cfg(feature = "lua")]
        Some(RulesKind::Lua) => Ok(RulesBackend::Lua(Box::new(
            pin_script::lua::LuaScriptBackend::new(source, names, cfg.lua)?,
        ))),
        #[cfg(feature = "wasmi")]
        Some(RulesKind::Wasm) => Ok(RulesBackend::Wasm(Box::new(
            pin_script::wasm::wasmi::WasmiBackend::new(&wasm_binary(source)?, names, cfg.wasm)?,
        ))),
        #[cfg(not(feature = "lua"))]
        Some(RulesKind::Lua) => Err(not_built_in(script_entry, "Lua", "lua")),
        #[cfg(not(feature = "wasmi"))]
        Some(RulesKind::Wasm) => Err(not_built_in(script_entry, "Wasm (wasmi)", "wasmi")),
        None => Err(ScriptError::UnsupportedBackend(format!(
            "{script_entry}: unknown script extension (expected .lua, .wasm or .wat)"
        ))),
    }
}

/// A loaded table: the boxed simulation and what its rules run on.
pub struct Engine {
    sim: Box<Simulation>,
    rules: RulesKind,
    entry: String,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("tick", &self.sim.tick())
            .field("rules", &self.rules)
            .field("entry", &self.entry)
            .finish_non_exhaustive()
    }
}

impl Engine {
    /// Loads the table in `vfs` with `cfg` and the rules backend of
    /// [`rules_backend`].
    ///
    /// # Errors
    /// The `SimError` of the load (bundle, validation, build, rules).
    pub fn from_vfs(vfs: &Vfs, cfg: SimConfig) -> Result<Engine, SimError> {
        Engine::from_vfs_wrapped(vfs, cfg, &mut |b| Box::new(b))
    }

    /// [`from_vfs`](Self::from_vfs), handing the rules backend to `wrap`
    /// before the simulation takes it (the stream check wraps Lua).
    ///
    /// # Errors
    /// As [`from_vfs`](Self::from_vfs).
    pub fn from_vfs_wrapped(
        vfs: &Vfs,
        cfg: SimConfig,
        wrap: &mut dyn FnMut(RulesBackend) -> Box<dyn ExternalScript>,
    ) -> Result<Engine, SimError> {
        let mut kind = None;
        let mut entry = String::new();
        let sim = Simulation::load_from_vfs_with_script(vfs, cfg, &mut |e, src, names| {
            entry = e.to_owned();
            let b = rules_backend(e, src, names, &cfg)?;
            kind = Some(b.kind());
            Ok(wrap(b))
        })?;
        let sim = Box::new(sim);
        let rules = kind.ok_or_else(|| SimError::Build("no rules backend was built".into()))?;
        Ok(Engine { sim, rules, entry })
    }

    /// The simulation.
    #[must_use]
    pub fn sim(&self) -> &Simulation {
        &self.sim
    }

    /// The simulation, mutably (stepping, replay operations).
    pub fn sim_mut(&mut self) -> &mut Simulation {
        &mut self.sim
    }

    /// The rules backend kind.
    #[must_use]
    pub fn rules(&self) -> RulesKind {
        self.rules
    }

    /// The manifest's `script_entry`.
    #[must_use]
    pub fn entry(&self) -> &str {
        &self.entry
    }
}

/// Installs the panic hook: on wasm32 a panic's message and location go to
/// `console.error` (the page shows them; the module then traps). Natively
/// it is a no-op that keeps Rust's default hook (stderr).
pub fn install_panic_hook() {
    #[cfg(target_arch = "wasm32")]
    std::panic::set_hook(Box::new(|info| {
        web_sys::console::error_1(&wasm_bindgen::JsValue::from_str(&info.to_string()));
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// REQ-WEB-001: the extension picks the backend, case-insensitively.
    #[test]
    fn extension_picks_the_backend_req_web_001() {
        assert_eq!(RulesKind::of_entry("rules.lua"), Some(RulesKind::Lua));
        assert_eq!(RulesKind::of_entry("x/RULES.LUA"), Some(RulesKind::Lua));
        assert_eq!(RulesKind::of_entry("rules.wasm"), Some(RulesKind::Wasm));
        assert_eq!(RulesKind::of_entry("rules.WAT"), Some(RulesKind::Wasm));
        assert_eq!(RulesKind::of_entry("rules.py"), None);
        assert_eq!(RulesKind::of_entry("rules"), None);
        assert_eq!(RulesKind::Lua.name(), "lua");
        assert_eq!(RulesKind::Wasm.name(), "wasm");
    }

    /// REQ-WEB-001: an unknown extension is `UnsupportedBackend` naming the
    /// entry.
    #[test]
    fn unknown_extension_is_refused_req_web_001() {
        let e = rules_backend(
            "rules.py",
            b"",
            &NameTables::default(),
            &SimConfig::default(),
        )
        .unwrap_err();
        assert!(
            matches!(&e, ScriptError::UnsupportedBackend(m) if m.contains("rules.py")),
            "{e:?}"
        );
    }

    /// REQ-WEB-001, R4: Lua runs exempt from the guard (its capped arena),
    /// wasmi does not; every query forwards to the backend.
    #[test]
    fn backend_forwards_and_exemption_req_web_001() {
        let names = NameTables::default();
        let cfg = SimConfig::default();
        let lua = rules_backend("rules.lua", b"function on_tick() end", &names, &cfg).unwrap();
        assert_eq!(lua.kind(), RulesKind::Lua);
        assert!(lua.alloc_exempt());
        assert!(!lua.is_faulted());
        assert_eq!((lua.fault_count(), lua.overflow_count()), (0, 0));
        assert!(lua.last_error().is_none());
        let wat = br#"(module (memory (export "memory") 1)
            (func (export "on_init")) (func (export "on_tick"))
            (func (export "on_switch_edge") (param i32 i32)))"#;
        let mut w = rules_backend("rules.wat", wat, &names, &cfg).unwrap();
        assert_eq!(w.kind(), RulesKind::Wasm);
        assert!(!w.alloc_exempt());
        assert!(!w.is_faulted());
        assert_eq!((w.fault_count(), w.overflow_count()), (0, 0));
        assert!(w.last_error().is_none());
        let view = pin_core::HostView::default();
        let mut rng = <pin_core::Pcg32 as pin_core::SeedableRng>::seed_from_u64(1);
        let mut cmd = pin_core::HostCommandQueue::default();
        let mut ctx = HostCtx {
            view: &view,
            rng: &mut rng,
            cmd: &mut cmd,
        };
        w.on_init(&mut ctx);
        w.on_tick(&mut ctx);
        w.on_switch_edge(SwitchId(1), SwitchEdge::Closed, &mut ctx);
        assert!(w.apply_reload(b"").is_err(), "no hot reload on the web");
        let bad = rules_backend("rules.wat", b"(module", &names, &cfg).unwrap_err();
        assert!(matches!(bad, ScriptError::Load(_)), "{bad:?}");
    }

    /// The native panic hook keeps the default (no-op install).
    #[test]
    fn panic_hook_installs_natively() {
        install_panic_hook();
    }
}
