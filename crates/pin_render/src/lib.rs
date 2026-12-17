//! `pin_render`: Rendering: display topology, wgpu context, PBR, reflections, post and displays.
//!
//! Module directories are pre-stubbed by Subphase 1.1 (PLAN.md §2.1, D3); each
//! module names the subphase that owns it.

// Preserve shader line numbers in browser validation errors without
// shipping several copies of the commentary in the engine module.
#[cfg(any(target_arch = "wasm32", test))]
mod shader_text;
macro_rules! shader_text {
    ($source:expr) => {{
        #[cfg(target_arch = "wasm32")]
        {
            const SOURCE: &str = $source;
            const TEXT: ([u8; SOURCE.len()], usize) =
                crate::shader_text::without_comments(SOURCE.as_bytes());
            const CODE: &str = match std::str::from_utf8(TEXT.0.split_at(TEXT.1).0) {
                Ok(code) => code,
                Err(_) => panic!("invalid WGSL source"),
            };
            CODE
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            $source
        }
    }};
}

pub mod backbox;
pub mod debug;
pub mod displays;
pub mod gpu;
pub mod pbr;
pub mod post;
pub mod raytrace;
pub mod reflections;
pub mod topology;
pub mod ui;
