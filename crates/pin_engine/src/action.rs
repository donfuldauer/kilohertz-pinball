//! Optional presentation of the stock lockdown-bar control. Resolve the
//! named lamp once from the validated snapshot on both native and web.

use pin_assets::{TableIds, Vfs};
use pin_core::snapshot::MAX_LAMPS;
use serde::Deserialize;

const FILE: &str = "action.toml";
const MAX_BYTES: u64 = 4096;

/// Stock action button finish. An absent LED leaves an opaque, unlit cap.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActionCap {
    /// Cap colour in sRGB bytes, including when the lamp is off.
    pub color: [u8; 3],
    /// Optional lamp-driven light, independent of switch travel.
    pub led: Option<ActionLed>,
}

/// Resolved lamp slot and colour for the stock action button.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActionLed {
    /// Index in `FrameStateSnapshot::lamps`.
    pub lamp: usize,
    /// Emitted colour in sRGB bytes.
    pub color: [u8; 3],
    /// Multiplier of the lamp's normalized level.
    pub intensity: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cap {
    schema_version: u32,
    color: String,
    led: Option<toml::Table>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Led {
    lamp: String,
    color: String,
    intensity: f64,
}

fn rgb(field: &str, value: &str) -> Result<[u8; 3], String> {
    if value.len() != 7
        || !value.starts_with('#')
        || !value.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
    {
        return Err(format!("{field} must be #rrggbb"));
    }
    Ok([1, 3, 5].map(|i| u8::from_str_radix(&value[i..i + 2], 16).expect("two ASCII hex digits")))
}

fn parse(bytes: &[u8], lamp_slot: impl FnOnce(&str) -> Option<usize>) -> Result<ActionCap, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "expected UTF-8")?;
    let cap: Cap = toml::from_str(text).map_err(|e| e.to_string())?;
    if cap.schema_version != 1 {
        return Err("schema_version must be 1".into());
    }
    let color = rgb("color", &cap.color)?;
    let led = if let Some(fields) = cap.led {
        // Serde also accepts positional arrays for derived structs. Require
        // a named table before decoding the fields, and check before rounding.
        let led: Led = fields.try_into().map_err(|e| format!("led: {e}"))?;
        if led.lamp.trim().is_empty() || led.lamp.len() > 128 {
            return Err("led.lamp must name a table lamp (1 to 128 bytes)".into());
        }
        let lamp = lamp_slot(&led.lamp)
            .filter(|&i| i < MAX_LAMPS)
            .ok_or_else(|| {
                format!(
                    "led.lamp {:?} must name an addressable table lamp",
                    led.lamp
                )
            })?;
        if !(0.0..=8.0).contains(&led.intensity) {
            return Err("led.intensity must be finite and within 0..=8".into());
        }
        Some(ActionLed {
            lamp,
            color: rgb("led.color", &led.color)?,
            intensity: led.intensity as f32,
        })
    } else {
        None
    };
    Ok(ActionCap { color, led })
}

pub(super) fn load(vfs: &Vfs, ids: &TableIds) -> Result<Option<ActionCap>, String> {
    if !vfs.exists(FILE) {
        return Ok(None);
    }
    // Snapshot VFS is immutable. Check the entry length before requesting
    // any bytes, including when the bundle is a compressed web upload.
    let size = vfs.file_size(FILE).map_err(|e| format!("{FILE}: {e}"))?;
    if size > MAX_BYTES {
        return Err(format!(
            "{FILE}: {size} bytes exceeds the {MAX_BYTES} byte limit"
        ));
    }
    let bytes = vfs.read(FILE).map_err(|e| format!("{FILE}: {e}"))?;
    parse(&bytes, |id| ids.lamp(id).map(|slot| usize::from(slot.0)))
        .map(Some)
        .map_err(|e| format!("{FILE}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::validate_snapshot;
    use std::io::{Cursor, Write};

    fn stored_zip(files: &[(&str, &[u8])]) -> zip::result::ZipResult<Vec<u8>> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for &(name, bytes) in files {
            zip.start_file(name, options)?;
            zip.write_all(bytes)?;
        }
        Ok(zip.finish()?.into_inner())
    }
    use pin_assets::ZipLimits;
    use pin_sim::load::BundleSnapshot;
    use proptest::prelude::*;

    const CAP: &str = "schema_version = 1\ncolor = '#1aB2fF'\n";
    const LIT: &str = "schema_version = 1\ncolor = '#1aB2fF'\n[led]\nlamp = 'blink_lamp'\ncolor = '#fd3001'\nintensity = 2.0\n";

    fn bundle(action: Option<&[u8]>) -> Vfs {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../pin_sim/tests/fixtures/replay_table");
        let src = Vfs::open(&dir).unwrap();
        let files = src
            .list()
            .into_iter()
            .map(|id| {
                let b = src.read(&id).unwrap();
                (id, b)
            })
            .collect::<Vec<_>>();
        let mut refs: Vec<_> = files
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_slice()))
            .collect();
        if let Some(a) = action {
            refs.push((FILE, a));
        }
        Vfs::from_zip_bytes(stored_zip(&refs).unwrap(), ZipLimits::default()).unwrap()
    }

    #[test]
    fn req_view_005_validate_snapshot_resolves_opt_in_and_rejects_unknown_lamps() {
        let checked = |text: Option<&str>| {
            let vfs = bundle(text.map(str::as_bytes));
            let snapshot = BundleSnapshot::from_vfs(&vfs).unwrap();
            validate_snapshot("replay_fixture", snapshot).map(|t| t.action)
        };
        assert_eq!(checked(None).unwrap(), None);
        let color = [26, 178, 255];
        assert_eq!(
            checked(Some(CAP)).unwrap(),
            Some(ActionCap { color, led: None })
        );
        assert_eq!(
            checked(Some(LIT)).unwrap(),
            Some(ActionCap {
                color,
                led: Some(ActionLed {
                    lamp: 1,
                    color: [253, 48, 1],
                    intensity: 2.
                })
            })
        );
        let error = checked(Some(&LIT.replace("blink_lamp", "missing"))).unwrap_err();
        assert!(
            error.contains("replay_fixture: action.toml: led.lamp") && error.contains("missing"),
            "{error}"
        );
    }

    proptest! {
        /// R11: exercise UTF-8 rejection, arbitrary TOML text and mutations
        /// that reach the colour, intensity and lamp validation paths.
        #[test]
        fn r11_action_toml_survives_random_bytes(
            bytes in prop::collection::vec(any::<u8>(), 0..=MAX_BYTES as usize),
            index in 0..LIT.len(),
            byte in any::<u8>(),
        ) {
            static IDS: std::sync::OnceLock<TableIds> = std::sync::OnceLock::new();
            let ids = IDS.get_or_init(|| {
                let snapshot = BundleSnapshot::from_vfs(&bundle(None)).unwrap();
                validate_snapshot("replay_fixture", snapshot).unwrap().table.ids.clone()
            });
            let ascii: Vec<_> = bytes.iter().map(|b| b & 0x7f).collect();
            let mut edited = LIT.as_bytes().to_vec();
            edited[index] = byte;
            for input in [bytes, ascii, edited] {
                let zip = stored_zip(&[(FILE, &input)]).unwrap();
                let vfs = Vfs::from_zip_bytes(zip, ZipLimits::default()).unwrap();
                match load(&vfs, ids) {
                    Err(error) => prop_assert!(error.starts_with("action.toml: "), "{error}"),
                    Ok(None) => prop_assert!(false, "present action.toml ignored"),
                    Ok(Some(cap)) => if let Some(led) = cap.led {
                        prop_assert!(led.lamp < MAX_LAMPS);
                        prop_assert!((0.0..=8.0).contains(&led.intensity));
                    },
                }
            }
        }
    }

    #[test]
    fn req_view_005_bounded_action_file() {
        let mut cap = CAP.as_bytes().to_vec();
        cap.resize(MAX_BYTES as usize, b' ');
        assert!(
            load(&bundle(Some(&cap)), &TableIds::default())
                .unwrap()
                .is_some()
        );
        cap.push(0xff);
        let error = load(&bundle(Some(&cap)), &TableIds::default()).unwrap_err();
        assert!(error.contains("4096"), "{error}");
        let error = load(&bundle(Some(&[0xff])), &TableIds::default()).unwrap_err();
        assert!(error.contains("UTF-8"), "{error}");
    }

    #[test]
    fn req_view_005_strict_action_schema_and_lamp_bounds() {
        for (from, to) in [
            ("schema_version = 1", ""),
            ("schema_version = 1", "schema_version = 2"),
            ("color = '#1aB2fF'", ""),
            ("color = '#fd3001'", ""),
            ("#1aB2fF", "123456"),
            ("#1aB2fF", "#aaébb"),
            ("#fd3001", "#1234xy"),
            ("lamp = 'blink_lamp'", ""),
            ("blink_lamp", " "),
            ("intensity = 2.0", ""),
            ("2.0", "nan"),
            ("2.0", "inf"),
            ("2.0", "-0.01"),
            ("2.0", "8.01"),
            ("2.0", "8.00000001"),
            ("2.0", "'2'"),
            ("2.0", "2.0\nunknown = 1"),
            ("[led]", "hidden = 1\n[led]"),
            ("[led]", "[not_led]"),
        ] {
            let text = LIT.replace(from, to);
            assert!(parse(text.as_bytes(), |_| Some(5)).is_err(), "{text}");
        }
        let positional = format!("{CAP}led = ['blink_lamp', '#fd3001', 2.0]");
        assert!(parse(positional.as_bytes(), |_| Some(1)).is_err());
        assert!(parse(LIT.as_bytes(), |_| Some(MAX_LAMPS)).is_err());
        for level in ["0.0", "8.0"] {
            let text = LIT.replace("2.0", level);
            assert!(parse(text.as_bytes(), |_| Some(MAX_LAMPS - 1)).is_ok());
        }
    }
}
