//! Per-value validation of a parsed `config.toml` and the preservation of
//! unknown keys.

use super::*;

/// Whether `raw` alone deserializes as an [`AppConfig`].
pub(super) fn deserializes(raw: &toml::Table) -> Result<(), String> {
    toml::Value::Table(raw.clone())
        .try_into::<AppConfig>()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// `value` wrapped in the tables of `path` (`["a", "b"]` → `{a = {b = value}}`).
pub(super) fn wrap(path: &[&str], value: toml::Value) -> toml::Table {
    let mut v = value;
    for key in path[1..].iter().rev() {
        let mut t = toml::Table::new();
        t.insert((*key).to_owned(), v);
        v = toml::Value::Table(t);
    }
    let mut t = toml::Table::new();
    t.insert(path[0].to_owned(), v);
    t
}

/// Drops the value at `path` (a known table key) when it is not a table.
pub(super) fn drop_non_table(raw: &mut toml::Table, path: &[&str], w: &mut Vec<ConfigWarning>) {
    let (last, parents) = path.split_last().expect("non-empty path");
    let mut t = raw;
    for key in parents {
        match t.get_mut(*key) {
            Some(toml::Value::Table(next)) => t = next,
            _ => return,
        }
    }
    if let Some(v) = t.get(*last)
        && !v.is_table()
    {
        let kind = v.type_str();
        bad(
            w,
            &path.join("."),
            format!("expected a table, found {kind}"),
        );
        t.remove(*last);
    }
}

/// Keeps every known value of `raw` that deserializes on its own (checked
/// per top-level key, then per key inside a failing known section of
/// [`SECTIONS`]) and drops the rest with one [`ConfigWarning::InvalidValue`] each.
/// Unknown keys are kept untouched (they end up in `extra`).
pub(super) fn drop_bad_values(mut raw: toml::Table, w: &mut Vec<ConfigWarning>) -> toml::Table {
    // serde accepts an array of tables (`[[calibration]]`) where a struct is
    // expected; every known table key must hold a table (4.4 review N13).
    for (path, _) in all_sections() {
        drop_non_table(&mut raw, path, w);
    }
    if deserializes(&raw).is_ok() {
        return raw;
    }
    fn clean(
        path: &mut Vec<String>,
        value: toml::Value,
        w: &mut Vec<ConfigWarning>,
    ) -> Option<toml::Value> {
        let keys: Vec<&str> = path.iter().map(String::as_str).collect();
        let err = match deserializes(&wrap(&keys, value.clone())) {
            Ok(()) => return Some(value),
            Err(e) => e,
        };
        // Only a known section is cleaned key by key; a table where a scalar
        // setting belongs (`wireframe = {}`) is dropped whole, or the cleaned
        // (still invalid) table would fail the final conversion and reset
        // every setting.
        let section = all_sections().any(|(p, _)| p == keys.as_slice());
        match value {
            toml::Value::Table(t) if section => {
                let mut out = toml::Table::new();
                for (k, v) in t {
                    path.push(k.clone());
                    if let Some(v) = clean(path, v, w) {
                        out.insert(k, v);
                    }
                    path.pop();
                }
                Some(toml::Value::Table(out))
            }
            v => {
                let key = keys.join(".");
                bad(
                    w,
                    &key,
                    truncate_message(format!("{v} is not valid here ({})", err.trim_end())),
                );
                None
            }
        }
    }
    let mut out = toml::Table::new();
    for (k, v) in raw {
        if !TOP_KEYS.contains(&k.as_str()) {
            out.insert(k, v);
            continue;
        }
        let mut path = vec![k.clone()];
        if let Some(v) = clean(&mut path, v, w) {
            out.insert(k, v);
        }
    }
    out
}

/// Adds every key of `src` missing from `dst`, recursing into tables both
/// have. Keys `dst` already has (known settings) win.
pub(super) fn merge_missing(dst: &mut toml::Table, src: &toml::Table) {
    for (k, v) in src {
        match (dst.get_mut(k), v) {
            (None, _) => {
                dst.insert(k.clone(), v.clone());
            }
            (Some(toml::Value::Table(d)), toml::Value::Table(s)) => merge_missing(d, s),
            (Some(_), _) => {}
        }
    }
}

/// Reports unknown keys and stores the nested ones in `config.extra` at their
/// paths (top-level ones are already there through `#[serde(flatten)]`).
pub(super) fn collect_unknown(
    raw: &toml::Table,
    config: &mut AppConfig,
    warnings: &mut Vec<ConfigWarning>,
) {
    for (key, value) in raw {
        if !TOP_KEYS.contains(&key.as_str()) {
            warnings.push(ConfigWarning::UnknownKey(key.clone()));
            // Kept exactly as parsed: the copy `#[serde(flatten)]` made went
            // through serde's buffered form, which turns TOML datetimes
            // into tables (so they would be written back as tables).
            config.extra.insert(key.clone(), value.clone());
        }
    }
    for (path, known) in all_sections() {
        let mut v = Some(raw);
        for key in path {
            v = v.and_then(|t| t.get(*key)).and_then(|x| x.as_table());
        }
        let Some(table) = v else { continue };
        let mut unknown = toml::Table::new();
        for (k, val) in table {
            if !known.contains(&k.as_str()) {
                warnings.push(ConfigWarning::UnknownKey(format!("{}.{k}", path.join("."))));
                unknown.insert(k.clone(), val.clone());
            }
        }
        if unknown.is_empty() {
            continue;
        }
        // Wrap `unknown` in its section path and merge it into `extra`.
        let mut wrapped = unknown;
        for key in path.iter().rev() {
            let mut t = toml::Table::new();
            t.insert((*key).to_owned(), toml::Value::Table(wrapped));
            wrapped = t;
        }
        merge_missing(&mut config.extra, &wrapped);
    }
}
