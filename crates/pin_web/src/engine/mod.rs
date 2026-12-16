//! Browser adapter for the portable engine (D43, REQ-WEB-001, REQ-WEB-003).
//! Keep the Rust entry points alongside the browser-specific hooks and exports.
#![deny(unsafe_code)]

#[cfg(target_arch = "wasm32")]
pub mod alloc;
#[cfg(target_arch = "wasm32")]
pub mod exports;

#[cfg(feature = "wasmi")]
pub use pin_engine::portable::wasm_binary;
pub use pin_engine::portable::{Engine, RulesBackend, RulesKind, rules_backend};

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
    use pin_core::ScriptError;
    use pin_script::NameTables;
    use pin_sim::SimConfig;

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
    #[cfg(all(feature = "lua", feature = "wasmi"))]
    fn backend_forwards_and_exemption_req_web_001() {
        use pin_core::{HostCtx, SwitchEdge, SwitchId, TableScriptBackend};
        use pin_sim::ExternalScript;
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
