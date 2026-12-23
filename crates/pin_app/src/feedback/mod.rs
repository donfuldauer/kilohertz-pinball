//! Opt-in cabinet feedback on Linux and macOS, **unverified on hardware**.
//!
//! Keep one [`CabinetFeedback`] across tables. It feeds the local telemetry
//! sender's packets to a [`FeedbackWorker`] through its [`FeedbackInput`].
//! Only trusted, local [`Binding`]s can connect logical elements to outputs.
//! The worker services timers even when telemetry is silent. Stop and join it
//! before pausing, leaving the table or closing SDL.
//!
//! The binary profile clips every pulse to 100 ms at the next poll. It cannot
//! reproduce continuous lighting or variable power. Software cannot guarantee
//! shutoff on a crash, unplug, stalled worker or hung driver. Actuators require
//! independently protected outputs, an external watchdog and a safety cutoff.
//! Never drive actuators directly.

mod app;
mod hid;
mod mapper;
mod relay;
mod session;
mod worker;

pub use app::{CabinetFeedback, FeedbackStatus};
pub(crate) use app::{FeedbackMap, parse_bindings};
pub use hid::{connect, relay_channels};
pub use mapper::{Mapper, Outcome, Update};
pub use relay::{Binding, RelayBank, Transport};
pub use session::FeedbackSessions;
pub use worker::{FeedbackInput, FeedbackWorker};

/// Display this status until physical acceptance on supported devices.
pub const HARDWARE_STATUS: &str = "unverified on hardware";

#[cfg(test)]
mod tests;
