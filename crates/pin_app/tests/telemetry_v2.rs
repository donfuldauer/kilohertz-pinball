//! #12. The app keeps v1 as the default and can push v2 through its
//! ordinary bounded telemetry ring.
use pin_app::orchestrator::{TelemetryFeed, TelemetryMap, TelemetrySources};
use pin_app::ui::AppConfig;
use pin_audio::telemetry::{TelemetryEncoder, decode_datagram_v2, telemetry_channel};
use pin_core::FrameStateSnapshot;

#[test]
fn session_output_is_explicit_and_survives_config_roundtrip() {
    assert!(!AppConfig::default().telemetry_v2);
    let loaded = AppConfig::from_toml_str("telemetry_v2=true\n[telemetry]\nenabled=true\n");
    assert!(loaded.warnings.is_empty());
    assert!(loaded.config.telemetry_v2);
    assert!(
        AppConfig::from_toml_str(&loaded.config.to_toml_string().unwrap())
            .config
            .telemetry_v2
    );
    let (tx, mut rx) = telemetry_channel(12);
    let mut feed = TelemetryFeed::with_encoder(
        tx,
        TelemetryMap::default(),
        TelemetryEncoder::with_session_id(42),
    );
    feed.tick(
        0,
        &FrameStateSnapshot::default(),
        &TelemetrySources::default(),
        &[],
    );
    for _ in 0..5 {
        let d = rx.pop().unwrap();
        let (h, _) = decode_datagram_v2(d.as_bytes()).unwrap();
        assert!(h.header.is_full_state());
        assert_eq!(h.session_id, 42);
    }
    assert!(rx.pop().is_none());
}
