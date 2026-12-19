//! `pin_audio`: Audio mixer, SSF channel mixer and UDP telemetry output.
//!
//! Module directories are pre-stubbed by Subphase 1.1 (PLAN.md §2.1, D3); each
//! module names the subphase that owns it.
//!
//! * [`mixer`] (Subphase 3.3): three-bus real-time mixer with voice limiting,
//!   callout ducking, WAV/Vorbis decoding and an SDL3 output stream (the
//!   output stream only with the default cargo feature `sdl`).
//! * [`pacing`]: pacing a device stream to the device's pulls (render just
//!   before the pull that takes the block) and timing a sound command to
//!   the pull that hands it to the device.
//! * [`report`]: audio output reporting (device, backend buffer, command to
//!   mix and mix to output timing), logging only.

pub mod mechanics;
pub mod mixer;
pub mod pacing;
pub mod report;
pub mod scene;
pub mod ssf;
pub mod telemetry;
pub mod web_track;

#[cfg(feature = "sdl")]
pub use mixer::SdlOutput;
pub use mixer::{
    Bus, DecodeError, Mixer, MixerConfig, Sample, SoundReceiver, SoundSender, SoundTrigger, decode,
    trigger_ring,
};
