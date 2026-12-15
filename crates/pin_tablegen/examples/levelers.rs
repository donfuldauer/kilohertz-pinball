//! Fit a cabinet to a requested playfield pitch and roll using only its feet.
//! Run with a cabinet.toml, target degrees and thread advance in mm/turn.
//! Writes a new cabinet manifest to stdout. Never redirect onto the input.

use pin_core::schema::cabinet::{CabinetManifest, deg_to_rad, playfield_attitude};
use std::error::Error;
use std::fmt::Write;

fn adjusted(input: &str, pitch: f64, roll: f64, advance: f64) -> Result<String, Box<dyn Error>> {
    if !advance.is_finite() || advance <= 0.0 {
        return Err("thread advance must be positive and finite (mm/turn)".into());
    }
    let mut cabinet = CabinetManifest::from_toml_str(input)?;
    let g = cabinet.resolve()?;
    let l = &g.legs;
    let legs = [&l.front_left, &l.front_right, &l.rear_left, &l.rear_right];
    // Invert Appendix A.4 (REQ-CAB-008), using the mean leg spacings
    // and removing the fixed playfield mounting angles first.
    let rise = |axis: usize, span: f32, target: f64, mount: f32| -> Result<f64, Box<dyn Error>> {
        let angle = target - f64::from(mount);
        if !angle.is_finite() || angle.abs() >= 90.0 {
            return Err("invalid angle relative to the mount".into());
        }
        let insets: f64 = legs
            .iter()
            .map(|leg| f64::from(leg.corner_inset[axis]))
            .sum();
        Ok((f64::from(span) - insets * 0.5) * libm::tan(deg_to_rad(angle)))
    };
    let dx = rise(0, g.body.width, roll, g.mount.roll_deg)?;
    let dy = rise(1, g.body.length, pitch, g.mount.pitch_deg)?;
    let offsets = [0.0, dx, dy, dx + dy];

    // All four effective lengths are one common height plus the rises.
    // Intersect the permitted heights and choose the closest achievable
    // mean to the old one, minimizing total squared adjustment.
    let (mut lower, mut upper, mut mean) = (f64::NEG_INFINITY, f64::INFINITY, 0.0);
    for (leg, rise) in legs.into_iter().zip(offsets) {
        let base = f64::from(leg.length) - rise;
        lower = pin_core::fmath::max_f64(lower, base + f64::from(leg.leveler.extension_min));
        upper = pin_core::fmath::min_f64(upper, base + f64::from(leg.leveler.extension_max));
        mean += (leg.effective_length_mm() - rise) * 0.25;
    }
    if lower > upper {
        return Err("requested attitude exceeds available leveler travel".into());
    }
    let h = mean.clamp(lower, upper);
    let o = cabinet.legs.get_or_insert_default();
    let mut result =
        String::from("# Leveler changes from the input cabinet (+ extends, - retracts)\n");
    for (i, (name, slot)) in [
        ("front_left", &mut o.front_left),
        ("front_right", &mut o.front_right),
        ("rear_left", &mut o.rear_left),
        ("rear_right", &mut o.rear_right),
    ]
    .into_iter()
    .enumerate()
    {
        let leg = legs[i];
        let ext = ((h + offsets[i] - f64::from(leg.length)) as f32)
            .clamp(leg.leveler.extension_min, leg.leveler.extension_max);
        slot.get_or_insert_default()
            .leveler
            .get_or_insert_default()
            .extension = Some(ext);
        let turns = (f64::from(ext) - f64::from(leg.leveler.extension)) / advance;
        if !(turns * 360.0).is_finite() {
            return Err("thread advance too small".into());
        }
        writeln!(
            result,
            "# {name} {turns:+.5} turns ({:+.2} degrees)",
            turns * 360.0
        )?;
    }
    let actual = playfield_attitude(&cabinet.resolve()?);
    if (actual.pitch_deg() - pitch).abs() > 1e-5 || (actual.roll_deg() - roll).abs() > 1e-5 {
        return Err("leveler precision insufficient for requested attitude".into());
    }
    writeln!(
        result,
        "# Playfield pitch {pitch:.6} degrees, roll {roll:.6} degrees"
    )?;
    result.push_str(&cabinet.to_toml_string()?);
    Ok(result)
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [path, pitch, roll, advance] = args.as_slice() else {
        return Err("usage: levelers CABINET_TOML PITCH_DEG ROLL_DEG MM_PER_TURN".into());
    };
    print!(
        "{}",
        adjusted(
            &std::fs::read_to_string(path)?,
            pitch.parse()?,
            roll.parse()?,
            advance.parse()?
        )?
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const DEFAULT: &str = "schema_version = 1\npreset = \"classic_standard\"\n";

    #[test]
    fn keeps_other_settings_and_uses_fractional_turns() {
        let input = format!(
            "{DEFAULT}\n[legs.front_left]\ncolour = \"#ffeebb\"\n[legs.front_left.leveler]\nextension = 1.0\n"
        );
        let out = adjusted(&input, 6.5, 0.0, 1.5).unwrap();
        let g = CabinetManifest::from_toml_str(&out)
            .unwrap()
            .resolve()
            .unwrap();
        assert_eq!(g.legs.front_left.colour, "#ffeebb");
        assert_eq!(g.legs.rear_right.leveler.extension, 0.25);
        assert!(out.contains("front_left -0.50000 turns (-180.00 degrees)"));
        assert!(out.contains("rear_right +0.16667 turns (+60.00 degrees)"));
    }

    #[test]
    fn invalid_or_unreachable_requests_fail() {
        for (pitch, roll, advance) in [
            (6.5, 0.0, 0.0),
            (7.0, f64::NAN, 1.0),
            (15.0, 0.0, 1.0),
            (6.5, -45.0, 1.0),
        ] {
            assert!(adjusted(DEFAULT, pitch, roll, advance).is_err());
        }
    }

    proptest! {
        #[test]
        fn achievable_angles_roundtrip(pitch in 6.1f64..6.9, roll in -0.25f64..0.25) {
            let out = adjusted(DEFAULT, pitch, roll, 1.25).unwrap();
            let g = CabinetManifest::from_toml_str(&out).unwrap().resolve().unwrap();
            let a = playfield_attitude(&g);
            prop_assert!((a.pitch_deg() - pitch).abs() < 1e-5);
            prop_assert!((a.roll_deg() - roll).abs() < 1e-5);
        }
    }
}
