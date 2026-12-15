//! Independent Tester helpers of the #108 KP-027 spec tests ("the app
//! draws every part and moves the mechanisms", SPEC §7.4 REQ-VIS-001,
//! REQ-VIS-002, REQ-VIS-007; SPEC Appendix A.5 "Dynamic mesh slot
//! convention").
//!
//! Black-box: everything here uses only the public API that existed before
//! #108 (`validate_table`, `load_checked`, `TableVisuals::of`,
//! `TableRenderer::{new, set_camera, render_to_image}`, `table_camera`),
//! the `pin_sim` simulation and autoplay bot, the generated bundle files
//! read through `pin_assets::load_gltf`, and the slot contract of SPEC
//! Appendix A.5 (independent maths in [`geom`] and [`scene`]).
//!
//! * [`Shipped`]: the four shipped tables, each bundle built once per test
//!   binary into a scratch folder exactly as its `tables/<name>/build.sh`
//!   does.
//! * [`scene::TableGeom`] poses the visible glTF geometry using the snapshot's
//!   slots and flipper states. It includes non-collider `visual:*` nodes,
//!   `mech:<id>.<part>`, flipper bats, the deck and imported `model:*`
//!   surfaces that double as colliders.
//! * [`games`]: the 30-game bot harness and its bounce / flipper-contact /
//!   held-ball detectors.
//! * `gpu` (with `gpu-tests`): renderer and image-region helpers.
#![allow(dead_code)]

pub mod games;
pub mod geom;
#[cfg(feature = "gpu-tests")]
pub mod gpu;
pub mod scene;

use pin_assetgen::{TableMeta, generate_kit_for_layout_hd};
use pin_core::schema::table::TableManifest;
use pin_tablegen::layout::parse_layout;
use pin_tablegen::write_bundle;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// One of the four shipped tables.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Shipped {
    /// `tables/greybox`.
    Greybox,
    /// `tables/apex_circuit`.
    Apex,
    /// `tables/sky_deck`.
    SkyDeck,
    /// `tables/feature_lab`.
    FeatureLab,
}

/// Every shipped table, in a fixed order.
pub const ALL: [Shipped; 4] = [
    Shipped::Greybox,
    Shipped::Apex,
    Shipped::SkyDeck,
    Shipped::FeatureLab,
];

impl Shipped {
    /// The folder name under `tables/`.
    pub fn dir_name(self) -> &'static str {
        match self {
            Shipped::Greybox => "greybox",
            Shipped::Apex => "apex_circuit",
            Shipped::SkyDeck => "sky_deck",
            Shipped::FeatureLab => "feature_lab",
        }
    }

    /// `tables/<name>` (the sources).
    pub fn src(self) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tables")
            .join(self.dir_name())
    }

    fn index(self) -> usize {
        ALL.iter().position(|&t| t == self).unwrap()
    }

    /// The bundle, built once per test binary.
    pub fn bundle(self) -> &'static Path {
        static DIRS: [OnceLock<PathBuf>; 4] = [
            OnceLock::new(),
            OnceLock::new(),
            OnceLock::new(),
            OnceLock::new(),
        ];
        DIRS[self.index()].get_or_init(|| {
            let d = scratch(&format!("bundle_{}", self.dir_name()));
            build_bundle(self, &d);
            d
        })
    }
}

fn parse_hex(c: &str) -> [u8; 3] {
    let h = c.trim_start_matches('#');
    let b = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).expect("palette colour");
    [b(0), b(2), b(4)]
}

/// Builds the bundle of `t` into `out_dir`, as `tables/<name>/build.sh`
/// does. Feature Lab uses `pin_tablegen::backbox::build_from_hd`
/// (the `pin_tablegen build` command). The others use `generate_from_dir`
/// and `write_bundle`, the rules, backglass, layout, glass and display
/// scenes copied (and `rules.wasm` when committed), then the placeholder
/// kit.
pub fn build_bundle(t: Shipped, out_dir: &Path) {
    let src = t.src();
    if t == Shipped::FeatureLab {
        pin_tablegen::backbox::build_from_hd(&src, out_dir)
            .unwrap_or_else(|e| panic!("feature_lab build: {e}"));
        return;
    }
    let layout_text = std::fs::read_to_string(src.join("layout.toml")).expect("layout.toml");
    let table_text = std::fs::read_to_string(src.join("table.toml")).expect("table.toml");
    let layout = parse_layout(&layout_text).expect("layout.toml parses");
    let base = TableManifest::from_toml_str(&table_text).expect("table.toml parses");
    let generated = pin_tablegen::layout::generate_from_dir(&layout, &base, &src, true)
        .unwrap_or_else(|e| panic!("pin_tablegen: {e}"));
    write_bundle(&generated, out_dir).expect("write bundle");
    for f in ["rules.lua", "backglass.toml", "layout.toml", "glass.toml"] {
        std::fs::copy(src.join(f), out_dir.join(f)).unwrap_or_else(|e| panic!("copy {f}: {e}"));
    }
    if src.join("rules.wasm").is_file() {
        std::fs::copy(src.join("rules.wasm"), out_dir.join("rules.wasm")).expect("rules.wasm");
    }
    std::fs::create_dir_all(out_dir.join("display")).unwrap();
    let mut scenes: Vec<PathBuf> = std::fs::read_dir(src.join("display"))
        .expect("display/")
        .map(|e| e.expect("display entry").path())
        .filter(|p| p.extension().is_some_and(|e| e == "toml"))
        .collect();
    scenes.sort();
    for p in scenes {
        let to = out_dir.join("display").join(p.file_name().unwrap());
        std::fs::copy(&p, &to).unwrap_or_else(|e| panic!("copy {}: {e}", p.display()));
    }
    let meta = TableMeta {
        title: base.meta.name.clone(),
        palette: base.meta.palette.iter().map(|c| parse_hex(c)).collect(),
        seed: 0,
    };
    generate_kit_for_layout_hd(&meta, &layout, &base, out_dir).expect("placeholder kit");
}

/// A fresh scratch directory under the target dir (tests never share one).
pub fn scratch(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let p = base.join(format!(
        "pin_app_kp027_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

/// Copies the folder `from` into `to` (recursively, sorted).
pub fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    let mut entries: Vec<_> = std::fs::read_dir(from)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for p in entries {
        let dest = to.join(p.file_name().unwrap());
        if p.is_dir() {
            copy_dir(&p, &dest);
        } else {
            std::fs::copy(&p, &dest).unwrap();
        }
    }
}

/// A scratch copy of the bundle of `t`.
pub fn bundle_copy(t: Shipped, tag: &str) -> PathBuf {
    let to = scratch(tag);
    copy_dir(t.bundle(), &to);
    to
}

/// Runs `f` on a thread with a 16 MiB stack.
pub fn on_big_stack<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(f)
        .expect("spawn")
        .join()
        .unwrap_or_else(|e| std::panic::resume_unwind(e))
}
