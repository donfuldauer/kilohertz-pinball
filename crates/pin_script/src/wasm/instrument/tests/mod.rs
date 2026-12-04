//! Unit tests of the instrumentation (#171 KP-077 fuel; #172 KP-078 call
//! depth, caps, NaN canonicalisation, start export, renaming; SPEC §3.4,
//! D10, REQ-WEB-006).
//!
//! `neutral` needs no engine. The rest compare the instrumented module
//! (run on wasmtime without engine fuel, and on wasmi with the `wasmi`
//! feature) against the original module on native wasmtime 50.0.1 with
//! `consume_fuel`: equal outcome, equal fuel used, equal host calls, and the
//! same smallest budget that completes (the kill point).

mod neutral;
mod production;

#[cfg(feature = "wasmtime")]
mod harness;

#[cfg(feature = "wasmtime")]
mod bulk;
#[cfg(feature = "wasmtime")]
mod caps;
#[cfg(feature = "wasmtime")]
mod control;
#[cfg(feature = "wasmtime")]
mod depth;
#[cfg(feature = "wasmtime")]
mod nan;
#[cfg(feature = "wasmtime")]
mod programs;
#[cfg(feature = "wasmtime")]
mod start;
#[cfg(feature = "wasmtime")]
mod sweep;
