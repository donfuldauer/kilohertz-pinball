//! Single-window browser controls and per-table sound decoding.
#[cfg(all(target_arch = "wasm32", any(feature = "webgpu", feature = "webgl")))]
mod overlay;
#[cfg(all(target_arch = "wasm32", any(feature = "webgpu", feature = "webgl")))]
pub(crate) use overlay::{Menu, SoundBank};

#[cfg(any(
    test,
    all(target_arch = "wasm32", any(feature = "webgpu", feature = "webgl"))
))]
pub(crate) mod insets;

#[cfg(any(
    test,
    all(target_arch = "wasm32", any(feature = "webgpu", feature = "webgl"))
))]
pub(crate) mod scores;
