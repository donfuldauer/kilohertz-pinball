//! Browser player bindings for the rendered WebGPU and WebGL2 artifacts.
//! The existing Node surface remains available without GPU initialisation.

#[cfg(all(target_arch = "wasm32", any(feature = "webgpu", feature = "webgl")))]
mod player;

#[cfg(all(target_arch = "wasm32", any(feature = "webgpu", feature = "webgl")))]
mod tracks;
