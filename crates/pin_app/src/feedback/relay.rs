use super::Update;
use arrayvec::ArrayVec;
use pin_core::schema::table::DofElementType;
use std::io;
use std::time::Duration;

/// A trusted local choice of which logical element may drive a channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Binding {
    /// DOF element type.
    pub element_type: DofElementType,
    /// DOF number within that type.
    pub number: u16,
    /// One-based physical output number.
    pub channel: u8,
}

/// The output boundary for the binary HID profile.
pub trait Transport {
    /// Write one complete report, returning an error on short writes.
    fn write(&mut self, report: &[u8; 9]) -> io::Result<()>;
}

pub(super) fn validate(channels: u8, bindings: &[Binding]) -> io::Result<()> {
    if !matches!(channels, 1 | 2 | 4 | 8) || bindings.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid relay capacity or empty bindings",
        ));
    }
    for (index, binding) in bindings.iter().enumerate() {
        if !(1..=channels).contains(&binding.channel)
            || bindings[..index].iter().any(|prior| {
                prior.channel == binding.channel
                    || (prior.element_type, prior.number) == (binding.element_type, binding.number)
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid or duplicate relay binding",
            ));
        }
    }
    Ok(())
}

const MAX_PULSE: Duration = Duration::from_millis(100);
pub(super) const MIN_OFF: Duration = Duration::from_millis(100);

struct Output {
    binding: Binding,
    on_since: Option<Duration>,
    off_since: Option<Duration>,
    // Even a trigger suppressed during lockout must fall before another rise.
    held: bool,
}

impl Output {
    fn change(&mut self, on: bool, now: Duration, allow_rise: bool) -> Option<bool> {
        if self.held == on {
            return None;
        }
        self.held = on;
        if on {
            if !allow_rise || self.off_since.is_some_and(|off| now - off < MIN_OFF) {
                return None;
            }
            self.on_since = Some(now);
        } else {
            self.on_since.take()?;
            self.off_since = Some(now);
        }
        Some(on)
    }
}

/// A fail-off, edge-triggered bank of up to eight binary outputs.
///
/// Call [`Self::poll`] regularly from the same worker, independent of traffic.
/// All timestamps are elapsed time on a single monotonic clock. A transport
/// failure or backward clock permanently disarms the bank.
pub struct RelayBank<T: Transport> {
    device: T,
    outputs: ArrayVec<Output, 8>,
    last_time: Duration,
    armed: bool,
}

impl<T: Transport> RelayBank<T> {
    /// Validate all bindings before I/O, then reset every bound channel in
    /// order. Only capacities 1, 2, 4 and 8 with unique bindings are valid.
    pub fn new(device: T, channels: u8, bindings: &[Binding]) -> io::Result<Self> {
        validate(channels, bindings)?;
        let outputs = bindings
            .iter()
            .map(|&binding| Output {
                binding,
                on_since: None,
                off_since: None,
                held: false,
            })
            .collect();
        let mut bank = Self {
            device,
            outputs,
            last_time: Duration::ZERO,
            armed: false,
        };
        bank.all_off()?;
        bank.armed = true;
        Ok(bank)
    }

    /// Process one logical change after expiring overdue pulses. A nonzero
    /// edge can start one pulse, and zero releases the output immediately.
    pub fn apply(&mut self, update: Update, now: Duration) -> io::Result<()> {
        self.apply_level(update, now, true)
    }

    // Even a muted nonzero level consumes its edge. A later intensity
    // change must not retrigger a held output after reconfiguration.
    pub(super) fn apply_level(
        &mut self,
        update: Update,
        now: Duration,
        allow_rise: bool,
    ) -> io::Result<()> {
        self.poll(now)?;
        if let Some(output) = self.outputs.iter_mut().find(|output| {
            (output.binding.element_type, output.binding.number)
                == (update.element_type, update.number)
        }) && let Some(on) = output.change(update.value != 0, now, allow_rise)
        {
            let channel = output.binding.channel;
            self.transition(channel, on)?;
        }
        Ok(())
    }

    /// Turn off pulses aged at least 100 ms. Start the 100 ms cooldown at
    /// the actual OFF request, even if the worker was late to poll.
    pub fn poll(&mut self, now: Duration) -> io::Result<()> {
        if !self.armed {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "relay bank disarmed",
            ));
        }
        if now < self.last_time {
            self.shutdown()?;
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "relay clock moved backwards",
            ));
        }
        self.last_time = now;
        for index in 0..self.outputs.len() {
            let output = &mut self.outputs[index];
            if output
                .on_since
                .is_some_and(|start| now - start >= MAX_PULSE)
            {
                output.on_since = None;
                output.off_since = Some(now);
                let channel = output.binding.channel;
                self.transition(channel, false)?;
            }
        }
        Ok(())
    }

    /// Permanently disarm and attempt OFF on every bound channel, even if
    /// one fails. Repeated calls are harmless. Drop performs this best effort.
    pub fn shutdown(&mut self) -> io::Result<()> {
        if !self.armed {
            return Ok(());
        }
        self.armed = false;
        self.all_off()
    }

    fn transition(&mut self, channel: u8, on: bool) -> io::Result<()> {
        self.device.write(&report(channel, on)).inspect_err(|_| {
            let _ = self.shutdown();
        })
    }

    fn all_off(&mut self) -> io::Result<()> {
        let mut result = Ok(());
        for output in &self.outputs {
            // Evaluate every write, preserving the first error.
            result = result.and(self.device.write(&report(output.binding.channel, false)));
        }
        result
    }
}

impl<T: Transport> Drop for RelayBank<T> {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

fn report(channel: u8, on: bool) -> [u8; 9] {
    [0, if on { 0xff } else { 0xfd }, channel, 0, 0, 0, 0, 0, 0]
}
