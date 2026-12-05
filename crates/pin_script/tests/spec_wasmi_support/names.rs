//! Name tables of a production table from its `table.toml` text (#174
//! KP-080 tester helper; a line scan, no TOML dependency so the wasm32
//! example can use it too).
//!
//! Switches by their `number`; coils, lamps, magnets, diverters, flippers,
//! dispensers, sounds and scenes numbered in file order; ball profiles in
//! `[balls] profiles` order; persist keys in `[persist] keys` order (the
//! arrays may span several lines). Only for deterministic, valid ids in the
//! scripted production runs: both engines see the same tables, and every
//! name a production module asks for resolves (an unresolved name makes the
//! rules fault on purpose).

use pin_core::{
    CoilId, DispenserId, DiverterId, FlipperId, LampId, MagnetId, PersistKey, ProfileId, SceneId,
    SoundId, SwitchId,
};
use pin_script::NameTables;

/// The quoted strings of an array value (`["a", "b"]`).
fn strings(v: &str) -> Vec<String> {
    v.split('"')
        .enumerate()
        .filter(|(i, _)| i % 2 == 1)
        .map(|(_, s)| s.to_owned())
        .collect()
}

/// [`NameTables`] from `table.toml` text.
pub fn names_from_toml(text: &str) -> NameTables {
    let mut n = NameTables::default();
    let mut section = String::new();
    let mut id: Option<String> = None;
    let mut number: Option<u16> = None;
    let mut counts = [0u16; 16];
    let mut flush =
        |n: &mut NameTables, section: &str, id: &mut Option<String>, num: &mut Option<u16>| {
            let Some(name) = id.take() else {
                *num = None;
                return;
            };
            let mut idx = |k: usize| {
                let v = counts[k];
                counts[k] += 1;
                v
            };
            match section {
                "[[switches]]" => {
                    if let Some(k) = num.take() {
                        n.switches.push((name, SwitchId(k)));
                    }
                }
                "[[coils]]" => n.coils.push((name, CoilId(idx(1)))),
                "[[lamps]]" => n.lamps.push((name, LampId(idx(2)))),
                "[[magnets]]" => n.magnets.push((name, MagnetId(idx(3)))),
                "[[diverters]]" => n.diverters.push((name, DiverterId(idx(4)))),
                "[[flippers]]" => n.flippers.push((name, FlipperId(idx(5)))),
                "[[dispensers]]" => n.dispensers.push((name, DispenserId(idx(6)))),
                "[[sounds]]" => n.sounds.push((name, SoundId(idx(8)))),
                "[[scenes]]" => n.scenes.push((name, SceneId(idx(9)))),
                _ => {}
            }
            *num = None;
        };
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let line = line.trim();
        if line.starts_with('[') {
            flush(&mut n, &section, &mut id, &mut number);
            section = line.to_owned();
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        let array = |first: &str, lines: &mut std::str::Lines<'_>| -> Vec<String> {
            let mut all = first.to_owned();
            while all.matches('[').count() > all.matches(']').count() {
                match lines.next() {
                    Some(l) => all.push_str(l),
                    None => break,
                }
            }
            strings(&all)
        };
        match (section.as_str(), k) {
            (_, "id") => id = Some(v.trim_matches('"').to_owned()),
            (_, "number") => number = v.parse().ok(),
            ("[persist]", "keys") => {
                for (i, key) in array(v, &mut lines).into_iter().enumerate() {
                    n.persist.push((key, PersistKey(i as u16)));
                }
            }
            ("[balls]", "profiles") => {
                for (i, p) in array(v, &mut lines).into_iter().enumerate() {
                    n.profiles.push((p, ProfileId(i as u16)));
                }
            }
            _ => {}
        }
    }
    flush(&mut n, &section, &mut id, &mut number);
    n
}
