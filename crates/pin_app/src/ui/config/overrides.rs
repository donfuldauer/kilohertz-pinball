//! Generic per-table overrides: a global setting plus an optional value per
//! table id, stored as a `BTreeMap<String, T>` (a `"<table id>" = value`
//! table in `config.toml`).
//!
//! The camera override (`[camera_overrides]`) is the first user; later
//! per-table settings reuse these functions with their own [`OverrideSpec`].
//! Keys are table ids ([`is_override_table_id`]: 1..=[`MAX_TABLE_ID_BYTES`]
//! bytes), the map holds at most [`OverrideSpec::cap`] entries, and each
//! entry read from a file is checked alone: a bad one is dropped with a
//! [`ConfigWarning::InvalidValue`], the rest are kept.

use super::*;
use serde::de::DeserializeOwned;
use std::collections::BTreeMap;

/// Most per-table camera overrides ([`AppConfig::camera_overrides`]) kept;
/// further entries in the file are dropped with a warning, and the menu
/// adds no new one while this many exist.
pub const MAX_CAMERA_OVERRIDES: usize = 256;

/// Longest table id (bytes) used as a [`AppConfig::camera_overrides`] key;
/// a longer (or empty) id gets no override.
pub const MAX_TABLE_ID_BYTES: usize = 128;

/// Whether `id` may key a per-table camera override: 1 to
/// [`MAX_TABLE_ID_BYTES`] bytes.
pub fn is_override_table_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_TABLE_ID_BYTES
}

/// Default most entries of a per-table override map (the camera's
/// [`MAX_CAMERA_OVERRIDES`]).
pub const DEFAULT_MAX_TABLE_OVERRIDES: usize = MAX_CAMERA_OVERRIDES;

/// Names and limit of one per-table override table, used in warning texts
/// and as the entry cap.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct OverrideSpec {
    /// TOML table name, e.g. `camera_overrides`; warning keys are
    /// `<section>.<id>`.
    pub section: &'static str,
    /// What a value is, for the "not valid" warning text, e.g.
    /// `a camera preset id`.
    pub value_name: &'static str,
    /// Plural noun for the "more than N" warning text, e.g.
    /// `camera overrides`.
    pub plural: &'static str,
    /// Most entries kept.
    pub cap: usize,
}

/// The value for `table_id` in `map`, or `global` when the table has no
/// entry.
pub fn get_or<T: Copy>(map: &BTreeMap<String, T>, table_id: &str, global: T) -> T {
    map.get(table_id).copied().unwrap_or(global)
}

/// Sets the override of `table_id`. Refused (returns `false`, `map`
/// unchanged) when `table_id` is not [`is_override_table_id`] or when it
/// would be a new entry beyond `cap`; replacing an existing entry always
/// works.
pub fn set<T>(map: &mut BTreeMap<String, T>, table_id: &str, value: T, cap: usize) -> bool {
    if !is_override_table_id(table_id) {
        return false;
    }
    if !map.contains_key(table_id) && map.len() >= cap {
        return false;
    }
    map.insert(table_id.to_owned(), value);
    true
}

/// Removes the override of `table_id` (the table then follows the global
/// value). Returns whether there was one.
pub fn clear<T>(map: &mut BTreeMap<String, T>, table_id: &str) -> bool {
    map.remove(table_id).is_some()
}

/// Removes `spec.section` from `raw` and returns its valid entries (in key
/// order, at most `spec.cap`). A non-table value, a key that is not
/// [`is_override_table_id`], a value that does not deserialize as `T` and
/// every entry past the cap are dropped with one
/// [`ConfigWarning::InvalidValue`] each (the key path holds at most
/// [`MAX_TABLE_ID_BYTES`] characters of the id).
pub fn take_table<T: DeserializeOwned>(
    raw: &mut toml::Table,
    spec: &OverrideSpec,
    w: &mut Vec<ConfigWarning>,
) -> BTreeMap<String, T> {
    let mut out = BTreeMap::new();
    let Some(value) = raw.remove(spec.section) else {
        return out;
    };
    let toml::Value::Table(table) = value else {
        let kind = value.type_str();
        bad(w, spec.section, format!("expected a table, found {kind}"));
        return out;
    };
    for (id, v) in table {
        let shown: String = id.chars().take(MAX_TABLE_ID_BYTES).collect();
        let key = format!("{}.{shown}", spec.section);
        if !is_override_table_id(&id) {
            bad(
                w,
                &key,
                format!("a table id must be 1..={MAX_TABLE_ID_BYTES} bytes"),
            );
            continue;
        }
        let parsed = match v.clone().try_into::<T>() {
            Ok(p) => p,
            Err(_) => {
                bad(
                    w,
                    &key,
                    truncate_message(format!("{v} is not {}", spec.value_name)),
                );
                continue;
            }
        };
        if out.len() >= spec.cap {
            bad(w, &key, format!("more than {} {}", spec.cap, spec.plural));
            continue;
        }
        out.insert(id, parsed);
    }
    out
}

/// Drops the entries of `map` whose key is not [`is_override_table_id`] and
/// the entries beyond `spec.cap` (last keys first), with one summary
/// [`ConfigWarning::InvalidValue`] for `spec.section` when any were dropped.
pub fn retain_valid<T>(
    map: &mut BTreeMap<String, T>,
    spec: &OverrideSpec,
    w: &mut Vec<ConfigWarning>,
) {
    let before = map.len();
    map.retain(|id, _| is_override_table_id(id));
    while map.len() > spec.cap {
        map.pop_last();
    }
    if map.len() != before {
        bad(
            w,
            spec.section,
            format!(
                "{} entries dropped (ids of 1..={MAX_TABLE_ID_BYTES} bytes, at most {} entries)",
                before - map.len(),
                spec.cap
            ),
        );
    }
}
