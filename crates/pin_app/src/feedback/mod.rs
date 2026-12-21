//! Opt-in cabinet feedback on Linux and macOS, **unverified on hardware**.
//!
//! Feed encoded telemetry to a [`Mapper`] on the output worker. Only trusted,
//! local [`Binding`]s can connect logical elements to outputs. Call
//! [`RelayBank::poll`] even when telemetry is silent, and shut down before
//! pausing or leaving the table.
//!
//! The binary profile clips every pulse to 100 ms at the next poll. It cannot
//! reproduce continuous lighting or variable power. Software cannot guarantee
//! shutoff on a crash, unplug, stalled worker or hung driver. Actuators require
//! independently protected outputs, an external watchdog and a safety cutoff.
//! Never drive actuators directly.

mod hid;
mod mapper;
mod relay;

pub use hid::{connect, relay_channels};
pub use mapper::{Mapper, Outcome, Update};
pub use relay::{Binding, RelayBank, Transport};

/// Display this status until physical acceptance on supported devices.
pub const HARDWARE_STATUS: &str = "unverified on hardware";

#[cfg(test)]
mod tests;
