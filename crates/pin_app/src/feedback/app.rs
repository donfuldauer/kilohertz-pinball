//! Resolve the local opt-in against one table. Hold reasons and saves
//! belong to the host. This owner never reads a preference from a table.

use super::{
    Binding, FeedbackSessions, RelayBank, Transport, mapper::source_index, relay::validate,
};
use crate::dof::ResolvedDofMap;
use crate::ui::config::CabinetConfig;
use arrayvec::ArrayVec;
use pin_audio::telemetry::Datagram;
use pin_core::schema::table::DofElementType;
use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Weak};
use std::time::Duration;

/// The local worker's state. Even an armed worker may still be waiting
/// for a complete, muted baseline. No state confirms an electrical level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeedbackStatus {
    /// The preference is disabled.
    Off,
    /// No local sender with a live tap.
    NoTelemetry,
    /// This table has no resolved feedback entries.
    NoMap,
    /// No channel has been assigned.
    NoBindings,
    /// A malformed, duplicate, stale or unsafe assignment.
    InvalidBindings,
    /// The game is held, including the resume countdown.
    Paused,
    /// No supported device was found on this attempt.
    Absent,
    /// Worker started, potentially still synchronizing.
    Armed,
    /// A terminal failure. This owner never retries.
    Fault,
}

type Bindings = ArrayVec<Binding, 8>;

// Exact ASCII grammar, including both zero and u16::MAX. The bank's
// validator also enforces uniqueness of both keys and channels.
pub(crate) fn parse_bindings(values: &[String]) -> Option<Bindings> {
    if values.len() > 8 {
        return None;
    }
    let mut out = Bindings::new();
    for value in values {
        let [kind, digits @ .., b'=', channel @ b'1'..=b'8'] = value.as_bytes() else {
            return None;
        };
        let element_type = match kind {
            b'S' => DofElementType::S,
            b'W' => DofElementType::W,
            b'L' => DofElementType::L,
            b'G' => DofElementType::G,
            b'E' => DofElementType::E,
            _ => return None,
        };
        if !(1..=5).contains(&digits.len())
            || (digits.len() > 1 && digits[0] == b'0')
            || !digits.iter().all(u8::is_ascii_digit)
        {
            return None;
        }
        out.push(Binding {
            element_type,
            number: std::str::from_utf8(digits).ok()?.parse().ok()?,
            channel: channel - b'0',
        });
    }
    if !out.is_empty() {
        validate(8, &out).ok()?;
    }
    Some(out)
}

type Key = (DofElementType, u16);

/// Ordered choices for the menu and the policy. Count invalid declarations
/// too, so filtering one cannot turn a duplicate into a unique key.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FeedbackMap {
    pub(crate) keys: Vec<Key>,
    pub(crate) present: bool,
    pub(crate) invalid: bool,
}

impl FeedbackMap {
    pub(crate) fn new(map: Option<&ResolvedDofMap>) -> Self {
        let Some(map) = map else {
            return Self::default();
        };
        let mut counts = HashMap::new();
        for entry in &map.entries {
            *counts
                .entry((entry.element_type, entry.number))
                .or_insert(0usize) += 1;
        }
        let mut result = Self {
            present: !map.entries.is_empty(),
            ..Self::default()
        };
        for entry in &map.entries {
            let key = (entry.element_type, entry.number);
            if source_index(entry.source.telemetry_kind(), entry.id).is_none() {
                result.invalid = true;
            } else if counts[&key] == 1 {
                result.keys.push(key);
            }
        }
        result
    }

    pub(crate) fn accepts(&self, bindings: &[Binding]) -> bool {
        !self.invalid
            && !bindings.is_empty()
            && bindings
                .iter()
                .all(|b| self.keys.contains(&(b.element_type, b.number)))
    }
}

type Start =
    dyn Fn(&mut FeedbackSessions, &ResolvedDofMap, &[Binding]) -> io::Result<bool> + Send + Sync;

#[derive(PartialEq, Eq)]
struct Decision {
    enabled: bool,
    bindings: Option<Bindings>,
    linked: bool,
    held: bool,
}

/// Application owner of one cabinet across table changes, pauses and edits.
/// Use valid saved local consent only. Stop before publishing a hold,
/// saving a feedback edit, changing tables or shutting down the platform.
/// Dropping the owner also stops and joins its worker.
pub struct CabinetFeedback {
    sessions: FeedbackSessions,
    start: Box<Start>,
    tap: Weak<()>,
    linked: bool,
    map: Option<ResolvedDofMap>,
    choices: FeedbackMap,
    last: Option<Decision>,
    status: FeedbackStatus,
}

impl Default for CabinetFeedback {
    /// Inactive until explicitly opted in. The native connector runs only
    /// on the device worker after validation and a successful sender open.
    fn default() -> Self {
        Self::new(FeedbackSessions::default(), |sessions, map, bindings| {
            sessions.arm(true, Some(map), bindings)
        })
    }
}

impl CabinetFeedback {
    fn new(
        sessions: FeedbackSessions,
        start: impl Fn(&mut FeedbackSessions, &ResolvedDofMap, &[Binding]) -> io::Result<bool>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            sessions,
            start: Box::new(start),
            tap: Weak::new(),
            linked: false,
            map: None,
            choices: FeedbackMap::default(),
            last: None,
            status: FeedbackStatus::Off,
        }
    }

    /// Inject a trusted elapsed clock and mock bank factory. Runs the
    /// factory on the normal worker with ordered, checked bindings. Neither
    /// absence nor failure can fall through to native discovery.
    pub fn with_mock<T: Transport + Send + 'static>(
        now: impl Fn() -> Duration + Send + Sync + 'static,
        open: impl Fn(&[Binding]) -> io::Result<Option<RelayBank<T>>> + Send + Sync + 'static,
    ) -> Self {
        let open = Arc::new(open);
        Self::new(
            FeedbackSessions::with_clock(now),
            move |sessions, map, bindings| {
                let open = Arc::clone(&open);
                let bindings = bindings.to_vec();
                sessions.arm_with(map, move || open(&bindings))
            },
        )
    }

    /// Obtain the sole observation callback for a new local sender. Drop
    /// the old callback first. A second concurrent tap is refused.
    pub fn tap(
        &mut self,
    ) -> io::Result<impl FnMut(Option<&Datagram>, u64) + Send + 'static + use<>> {
        let mut observe = self.sessions.tap()?;
        // A host's linked flag alone cannot prove the callback is alive.
        let lifetime = Arc::new(());
        self.tap = Arc::downgrade(&lifetime);
        self.linked = false;
        self.last = None;
        Ok(move |packet: Option<&Datagram>, loss| {
            let _keep_alive = &lifetime;
            observe(packet, loss);
        })
    }

    /// Install the loaded table's resolved map and consume the initial
    /// decision before the first tick. Set `linked` only for a successful
    /// sender with this owner's tap.
    pub fn attach(
        &mut self,
        map: Option<ResolvedDofMap>,
        linked: bool,
        settings: &CabinetConfig,
        held: bool,
    ) -> FeedbackStatus {
        self.choices = FeedbackMap::new(map.as_ref());
        self.map = map;
        self.linked = linked;
        self.last = None;
        self.service(settings, held)
    }

    /// Poll health even during silence, and act only on a changed decision.
    /// Neither idle service nor unrelated settings retry an absent device.
    pub fn service(&mut self, settings: &CabinetConfig, held: bool) -> FeedbackStatus {
        use FeedbackStatus::*;
        if self.sessions.check().is_err() {
            self.status = Fault;
            return Fault;
        }
        let decision = Decision {
            enabled: settings.feedback_enabled,
            bindings: parse_bindings(&settings.feedback_bindings),
            linked: self.linked && self.tap.strong_count() != 0,
            held,
        };
        if self.last.as_ref() == Some(&decision) {
            return self.status;
        }

        let status = if !decision.enabled {
            Off
        } else if !decision.linked {
            NoTelemetry
        } else if !self.choices.present {
            NoMap
        } else if settings.feedback_bindings.is_empty() {
            NoBindings
        } else if !decision
            .bindings
            .as_ref()
            .is_some_and(|b| self.choices.accepts(b))
        {
            InvalidBindings
        } else if held {
            Paused
        } else {
            Armed
        };
        self.status = if let (Armed, Some(map), Some(bindings)) =
            (status, self.map.as_ref(), decision.bindings.as_ref())
        {
            match (self.start)(&mut self.sessions, map, bindings) {
                Ok(true) => Armed,
                Ok(false) => Absent,
                Err(e)
                    if e.kind() == io::ErrorKind::NotConnected && self.sessions.check().is_ok() =>
                {
                    NoTelemetry
                }
                Err(_) => Fault,
            }
        } else if self.sessions.stop().is_err() {
            Fault
        } else {
            status
        };
        self.last = Some(decision);
        self.status
    }

    /// Cancel pending and live output, attempt OFF and join. Preserve the
    /// safety interval and any terminal fault. The next service makes a
    /// fresh decision, even after two opposite edits in the same pump.
    pub fn stop(&mut self) -> io::Result<()> {
        self.last = None;
        self.sessions.stop()
    }
}

// #542 D. Check the exact two synthetic packets independently of the
// production encoder and consume them before reusing a listener.
#[cfg(test)]
pub(super) fn expect_off(socket: &std::net::UdpSocket, tick: u64, session: Option<u64>) {
    use pin_core::telemetry::{TelemetryKind, decode_datagram, decode_datagram_v2};
    for (offset, count) in [(0, 180), (180, 108)] {
        let mut buf = [0; 2048];
        let len = socket.recv(&mut buf).unwrap();
        let (header, entries) = match session {
            None => decode_datagram(&buf[..len]).unwrap(),
            Some(id) => {
                let (stamp, entries) = decode_datagram_v2(&buf[..len]).unwrap();
                assert_eq!(stamp.session_id, id);
                (stamp.header, entries)
            }
        };
        assert_eq!((header.tick, header.flags, entries.len()), (tick, 0, count));
        for (i, entry) in entries.iter().enumerate() {
            let n = (offset + i) as u16;
            let element = if n < 256 {
                (TelemetryKind::Coil, n)
            } else {
                (TelemetryKind::Magnet, n - 256)
            };
            assert_eq!((entry.kind, entry.id), element);
            assert_eq!(entry.value.to_bits(), 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dof::{DofMapEntry, DofSourceKind};
    use pin_audio::telemetry::{DatagramBatch, TelemetryEncoder, TelemetryState};
    use pin_core::schema::table::DofElementType::{L, W};
    use proptest::prelude::*;
    use std::sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    };

    fn map() -> ResolvedDofMap {
        let entry = |element_type, source, id| DofMapEntry {
            source,
            id,
            name: String::new(),
            element_type,
            number: 7,
        };
        ResolvedDofMap {
            rom_name: String::new(),
            table_name: String::new(),
            entries: vec![
                entry(W, DofSourceKind::Switch, 0),
                entry(L, DofSourceKind::Lamp, 255),
            ],
        }
    }

    fn enabled() -> CabinetConfig {
        CabinetConfig {
            feedback_enabled: true,
            feedback_bindings: vec!["L7=3".into(), "W7=1".into()],
            ..CabinetConfig::default()
        }
    }

    struct Mock(mpsc::Sender<Option<[u8; 9]>>);
    impl Transport for Mock {
        fn write(&mut self, report: &[u8; 9]) -> io::Result<()> {
            self.0.send(Some(*report)).unwrap();
            Ok(())
        }
    }
    impl Drop for Mock {
        fn drop(&mut self) {
            self.0.send(None).unwrap();
        }
    }

    /// #542 D1. Production constructors stay inert for the default config.
    /// Every candidate with consent uses the trusted mock factory.
    #[test]
    fn no_discovery_without_complete_consent_or_a_tap() {
        use FeedbackStatus::*;
        let mut native = CabinetFeedback::default();
        assert_eq!(
            native.attach(None, false, &CabinetConfig::default(), false),
            Off
        );
        native.stop().unwrap();
        let mut owner = CabinetFeedback::with_mock::<Mock>(
            || Duration::ZERO,
            |_| panic!("unexpected discovery"),
        );
        let settings = enabled();
        assert_eq!(
            owner.attach(Some(map()), true, &settings, false),
            NoTelemetry
        );
        let tap = owner.tap().unwrap();
        assert!(owner.tap().is_err());
        assert_eq!(
            owner.attach(Some(map()), false, &settings, false),
            NoTelemetry
        );
        assert_eq!(owner.attach(None, true, &settings, false), NoMap);
        let mut invalid = map();
        invalid.entries.clear();
        assert_eq!(owner.attach(Some(invalid), true, &settings, false), NoMap);
        for id in [0, 256] {
            let mut invalid = map();
            invalid.entries.push(DofMapEntry {
                id,
                ..invalid.entries[0].clone()
            });
            assert_eq!(
                owner.attach(Some(invalid), true, &settings, false),
                InvalidBindings
            );
        }
        let mut invalid = map();
        invalid.entries[0].source = DofSourceKind::Gi;
        invalid.entries[0].id = 32;
        assert_eq!(
            owner.attach(Some(invalid), true, &settings, false),
            InvalidBindings
        );
        assert_eq!(owner.attach(Some(map()), true, &settings, true), Paused);
        for bad in [
            "E7=1", "L7=1", "S65536=4", "w7=1", "W7=3", "W+7=1", "W07=1", "W7=9", "W7=0",
        ] {
            let mut request = settings.clone();
            request.feedback_bindings[1] = bad.into();
            assert_eq!(owner.service(&request, false), InvalidBindings);
        }
        let mut empty = settings.clone();
        empty.feedback_bindings.clear();
        assert_eq!(owner.service(&empty, false), NoBindings);
        drop(tap);
        assert_eq!(owner.service(&settings, false), NoTelemetry);
        owner.stop().unwrap();
    }

    /// #542 D1. A missing mock is tried once. The next explicit transition
    /// fails initialization permanently, including across a link change.
    #[test]
    fn absence_is_cached_and_setup_failure_latches() {
        use FeedbackStatus::*;
        let opens = Arc::new(AtomicU64::new(0));
        let count = Arc::clone(&opens);
        let mut owner = CabinetFeedback::with_mock::<Mock>(
            || Duration::ZERO,
            move |_| {
                if count.fetch_add(1, Ordering::Relaxed) == 0 {
                    Ok(None)
                } else {
                    Err(io::Error::other("mock setup failure"))
                }
            },
        );
        let mut settings = enabled();
        let tap = owner.tap().unwrap();
        assert_eq!(owner.attach(Some(map()), true, &settings, false), Absent);
        settings.playfield_mirror = true;
        for _ in 0..8 {
            assert_eq!(owner.service(&settings, false), Absent);
        }
        assert_eq!(opens.load(Ordering::Relaxed), 1);
        settings.feedback_enabled = false;
        assert_eq!(owner.service(&settings, false), Off);
        settings.feedback_enabled = true;
        assert_eq!(owner.service(&settings, false), Fault);
        drop(tap);
        assert!(owner.tap().is_err());
        assert_eq!(
            owner.attach(None, false, &CabinetConfig::default(), true),
            Fault
        );
        assert!(owner.stop().is_err());
        assert!(owner.stop().is_err());
        assert_eq!(opens.load(Ordering::Relaxed), 2);
    }

    fn send(
        tap: &mut impl FnMut(Option<&Datagram>, u64),
        encoder: &mut TelemetryEncoder,
        tick: u64,
        switch: bool,
        lamp: f32,
    ) {
        let mut state = TelemetryState::new();
        state.switches[0] = switch;
        state.lamps[255] = lamp;
        let mut batch = DatagramBatch::new();
        encoder.encode_tick(tick, &state, &[], &mut batch);
        for packet in batch.datagrams() {
            tap(Some(packet), 0);
        }
    }

    /// #542 D1–D3. Distinct same-numbered sources, exact writes, release,
    /// muted replacement, cooldown by receipt, loss during silence and Drop.
    #[test]
    fn ordered_reports_survive_transitions_and_drop() {
        use FeedbackStatus::*;
        for loss in [true, false] {
            let (events, seen) = mpsc::channel();
            let clock = Arc::new(AtomicU64::new(0));
            let time = Arc::clone(&clock);
            let host = std::thread::current().id();
            let mut owner = CabinetFeedback::with_mock(
                move || Duration::from_millis(time.load(Ordering::Acquire)),
                move |bindings| {
                    assert_ne!(host, std::thread::current().id());
                    assert_eq!(
                        bindings,
                        &[
                            Binding {
                                element_type: L,
                                number: 7,
                                channel: 3
                            },
                            Binding {
                                element_type: W,
                                number: 7,
                                channel: 1
                            },
                        ]
                    );
                    RelayBank::new(Mock(events.clone()), 4, bindings).map(Some)
                },
            );
            let event =
                |want| assert_eq!(seen.recv_timeout(Duration::from_secs(10)).unwrap(), want);
            let report = |on: bool, channel| {
                event(Some([
                    0,
                    if on { 0xff } else { 0xfd },
                    channel,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ]))
            };
            let off = || {
                report(false, 3);
                report(false, 1);
            };
            let settings = enabled();
            let mut tap = owner.tap().unwrap();
            assert_eq!(owner.attach(Some(map()), true, &settings, false), Armed);
            off();
            let mut enc = TelemetryEncoder::new();
            send(&mut tap, &mut enc, 0, true, 1.0);
            report(true, 1);
            report(true, 3);
            assert_eq!(owner.service(&settings, false), Armed);
            assert_eq!(owner.service(&settings, true), Paused);
            off();
            event(None);
            owner.stop().unwrap();
            clock.store(99, Ordering::Release);
            assert_eq!(owner.service(&settings, false), Armed);
            off();
            tap(None, 0);
            enc.force_full_state();
            send(&mut tap, &mut enc, 1, true, 1.0);
            tap(None, 0);
            enc.force_full_state();
            send(&mut tap, &mut enc, 2, false, 0.0);
            send(&mut tap, &mut enc, 3, true, 0.0);
            clock.store(100, Ordering::Release);
            send(&mut tap, &mut enc, 4, true, 1.0);
            report(true, 3);
            owner.stop().unwrap();
            off();
            event(None);
            drop(tap);
            let mut tap = owner.tap().unwrap();
            clock.store(200, Ordering::Release);
            assert_eq!(owner.attach(Some(map()), true, &settings, false), Armed);
            off();
            let mut enc = TelemetryEncoder::with_session_id(2);
            send(&mut tap, &mut enc, 0, false, 0.4);
            send(&mut tap, &mut enc, 1, false, 1.0);
            send(&mut tap, &mut enc, 2, true, 1.0);
            report(true, 1);
            clock.store(300, Ordering::Release);
            report(false, 1);
            if loss {
                tap(None, 1);
                assert_eq!(owner.service(&settings, false), Fault);
                assert!(owner.stop().is_err());
            }
            drop(owner);
            off();
            event(None);
            assert_eq!(seen.try_recv(), Err(mpsc::TryRecvError::Disconnected));
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        /// #542 D2. Every representable key and channel round-trips
        /// canonically. No parser accepts an arbitrary spelling as an alias.
        #[test]
        fn canonical_assignments(n in any::<u16>(), channel in 1u8..=8,
            text in proptest::collection::vec(any::<u8>(), 0..=20)) {
            for kind in ["S", "W", "L", "G", "E"] {
                let input = format!("{kind}{n}={channel}");
                let parsed = parse_bindings(std::slice::from_ref(&input)).unwrap();
                prop_assert_eq!(parsed.len(), 1);
                prop_assert_eq!((parsed[0].number, parsed[0].channel), (n, channel));
                prop_assert_eq!(format!("{:?}", parsed[0].element_type), kind);
            }
            let raw = String::from_utf8_lossy(&text).into_owned();
            if let Some(parsed) = parse_bindings(std::slice::from_ref(&raw)) {
                let b = parsed[0];
                prop_assert_eq!(raw, format!("{:?}{}={}", b.element_type, b.number, b.channel));
                prop_assert!((1..=8).contains(&b.channel));
            }
        }
    }
}
