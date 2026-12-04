//! Unit tests of the fuel instrumentation (#171 KP-077; SPEC §3.4, D10,
//! REQ-WEB-006).
//!
//! `neutral` needs no engine. The rest compare the instrumented module
//! (run on wasmtime without engine fuel, and on wasmi with the `wasmi`
//! feature) against the original module on native wasmtime 50.0.1 with
//! `consume_fuel`: equal outcome, equal fuel used, equal host calls, and the
//! same smallest budget that completes (the kill point).

mod neutral;

#[cfg(feature = "wasmtime")]
mod harness;

#[cfg(feature = "wasmtime")]
mod bulk;
#[cfg(feature = "wasmtime")]
mod control;
#[cfg(feature = "wasmtime")]
mod programs;
#[cfg(feature = "wasmtime")]
mod sweep;
