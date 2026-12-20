//! Shared helpers of the #177 KP-083 implementer tests (`impl_*.rs`): the
//! built tables (once per test binary), a big-stack runner and the compact
//! golden files (`tests/fixtures/goldens/`; `PIN_WEB_BLESS=1` writes them
//! instead of comparing).
#![allow(dead_code)]

use pin_web::fixtures::{self, BuiltTable, Table};
use std::path::PathBuf;
use std::sync::OnceLock;

/// Runs `f` on a thread with a 64 MiB stack (Lua and wasmi rules).
pub fn on_big_stack<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(f)
        .expect("spawn")
        .join()
        .unwrap_or_else(|e| std::panic::resume_unwind(e))
}

/// The three tables, built once per test binary.
pub fn tables() -> &'static [BuiltTable] {
    static T: OnceLock<Vec<BuiltTable>> = OnceLock::new();
    T.get_or_init(|| {
        Table::ALL
            .iter()
            .map(|&t| fixtures::build_table(t).unwrap_or_else(|e| panic!("{}: {e}", t.name())))
            .collect()
    })
}

/// The built `t`.
pub fn table(t: Table) -> &'static BuiltTable {
    tables().iter().find(|b| b.table == t).expect("built table")
}

/// The CI fixture zip, built once.
pub fn ci_zip() -> &'static [u8] {
    static Z: OnceLock<Vec<u8>> = OnceLock::new();
    Z.get_or_init(|| fixtures::replay_table_zip().expect("replay_table zip"))
}

/// `tests/fixtures/goldens/<name>.golden`.
pub fn golden_path(name: &str) -> PathBuf {
    fixtures::fixtures_dir()
        .join("goldens")
        .join(format!("{name}.golden"))
}

/// Whether goldens are written instead of compared.
pub fn blessing() -> bool {
    std::env::var("PIN_WEB_BLESS").is_ok_and(|v| v == "1")
}

/// Compares the compact golden of `text` with the committed `name`
/// (or writes it when blessing); returns a difference message.
pub fn check_golden(name: &str, text: &str) -> Option<String> {
    let got = fixtures::compact_golden(text);
    let p = golden_path(name);
    if blessing() {
        std::fs::create_dir_all(p.parent().expect("dir")).expect("goldens dir");
        std::fs::write(&p, &got).expect("write golden");
        return None;
    }
    match std::fs::read_to_string(&p) {
        Ok(want) if want == got => None,
        Ok(want) => Some(format!("{name}: got\n{got}golden\n{want}")),
        Err(e) => Some(format!("{name}: golden {} missing ({e})", p.display())),
    }
}
