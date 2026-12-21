use crate::dof::ResolvedDofMap;
use pin_core::schema::table::DofElementType;
use pin_core::telemetry::{
    TelemetryHeader, TelemetryKind, VERSION_V2, decode_datagram, decode_datagram_v2,
};

/// One changed logical table element, before applying cabinet bindings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Update {
    /// Element type from the table's DOF map.
    pub element_type: DofElementType,
    /// Element number within this type.
    pub number: u16,
    /// 0/1 for switches and coils, 0..=255 for lamps and GI.
    pub value: u8,
}

/// Disposition of one complete telemetry packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Accepted, possibly with no changes.
    Applied,
    /// Invalid wire format. The mirror is untouched.
    Rejected,
    /// Outdated tick, unknown session or protocol downgrade. The mirror is untouched.
    Stale,
}

const IDS_PER_KIND: usize = 256;
const GI_IDS: usize = 32;
const SOURCE_COUNT: usize = 3 * IDS_PER_KIND + GI_IDS;

pub(super) fn source_index(kind: u8, id: u16) -> Option<usize> {
    let id = usize::from(id);
    let index = usize::from(kind) * IDS_PER_KIND + id;
    (id < IDS_PER_KIND && index < SOURCE_COUNT).then_some(index)
}

fn level(kind: TelemetryKind, value: f32) -> u8 {
    match kind {
        TelemetryKind::Switch | TelemetryKind::Coil => u8::from(value >= 0.5),
        // A NaN saturates to zero on conversion to an unsigned integer.
        _ => (f64::from(value).clamp(0.0, 1.0) * 255.0).round() as u8,
    }
}

#[derive(Default)]
struct Source {
    targets: Vec<(DofElementType, u16)>,
    last: Option<(u64, u8)>,
}

/// A single sender's ordered telemetry mirror and per-source DOF lookup.
pub struct Mapper {
    sources: Vec<Source>,
    session: Option<u64>,
    full_tick: Option<u64>,
    greatest_tick: u64,
}

impl Mapper {
    /// Compile a resolved table map in declaration order. Reject out-of-range
    /// telemetry IDs even if supplied by a caller other than the table loader.
    pub fn new(map: &ResolvedDofMap) -> Result<Self, String> {
        let mut sources = Vec::with_capacity(SOURCE_COUNT);
        sources.resize_with(SOURCE_COUNT, Source::default);
        for entry in &map.entries {
            let index = source_index(entry.source.telemetry_kind(), entry.id)
                .ok_or_else(|| format!("invalid {} id {}", entry.source.as_str(), entry.id))?;
            sources[index]
                .targets
                .push((entry.element_type, entry.number));
        }
        Ok(Self {
            sources,
            session: None,
            full_tick: None,
            greatest_tick: 0,
        })
    }

    /// Decode the entire packet before changing state. Synchronously emit
    /// changed mappings in packet order, then map order, without allocating.
    pub fn process(&mut self, packet: &[u8], mut emit: impl FnMut(Update)) -> Outcome {
        let (header, session, entries) = if packet.get(4) == Some(&VERSION_V2) {
            let Ok((session, entries)) = decode_datagram_v2(packet) else {
                return Outcome::Rejected;
            };
            (session.header, Some(session.session_id), entries)
        } else {
            let Ok((header, entries)) = decode_datagram(packet) else {
                return Outcome::Rejected;
            };
            (header, None, entries)
        };
        if !self.accept(header, session) {
            return Outcome::Stale;
        }
        for entry in entries {
            let Some(index) = source_index(entry.kind as u8, entry.id) else {
                continue;
            };
            let source = &mut self.sources[index];
            if source.last.is_some_and(|(tick, _)| tick > header.tick) {
                continue;
            }
            let value = level(entry.kind, entry.value);
            let prior = source.last.replace((header.tick, value));
            if prior.is_some_and(|(_, old)| value == old) {
                continue;
            }
            for &(element_type, number) in &source.targets {
                emit(Update {
                    element_type,
                    number,
                    value,
                });
            }
        }
        Outcome::Applied
    }

    fn accept(&mut self, header: TelemetryHeader, session: Option<u64>) -> bool {
        let full = header.is_full_state();
        let tick = header.tick;
        let below_full = self.full_tick.is_some_and(|last| tick < last);
        let restart = match (self.session, session) {
            (Some(_), None) => return false,
            (Some(old), Some(new)) if old != new => {
                if !full || new.wrapping_sub(old) >= 1 << 63 {
                    return false;
                }
                true
            }
            (None, Some(_)) => {
                if !full {
                    return false;
                }
                true
            }
            // V1 can only infer a restart from a full state. The bridge
            // tolerates reordering by up to 99 ticks above the full floor.
            (None, None) if full => {
                self.full_tick.is_none()
                    || below_full
                    || self.greatest_tick.saturating_sub(tick) >= 100
            }
            _ if below_full => return false,
            _ => false,
        };
        if restart {
            for source in &mut self.sources {
                source.last = None;
            }
            self.session = session;
            self.greatest_tick = tick;
        }
        if full {
            self.full_tick = Some(tick);
        }
        self.greatest_tick = self.greatest_tick.max(tick);
        true
    }
}
