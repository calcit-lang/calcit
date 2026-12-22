//! Definition-level revisions and three-way merges for one Snapshot.
//!
//! A Snapshot is split into independent units: each definition, each
//! namespace declaration, each entry, and the project fields. Transactions can
//! guard only the units they touch, and the Git merge driver merges per unit,
//! so edits to different definitions no longer invalidate or conflict with
//! each other. The stored Snapshot format is unchanged.

use std::collections::{BTreeMap, BTreeSet};

use calcit_core::snapshot::{self, Snapshot};
use md5::{Digest, Md5};
use serde::Serialize;

const SCOPE_PREFIX: &str = "scope:";
const ABSENT: &str = "absent";

/// Fingerprint of every unit in a Snapshot, keyed by a stable unit name such as
/// `def:app.main/main!`, `ns:app.main`, `entry:default` or `project`.
pub(crate) fn snapshot_units(snapshot: &Snapshot) -> Result<BTreeMap<String, String>, String> {
  let mut units = BTreeMap::new();
  units.insert("project".to_owned(), project_fingerprint(snapshot)?);
  for (name, entry) in &snapshot.entries {
    units.insert(format!("entry:{name}"), json_fingerprint(entry)?);
  }
  for (namespace, file) in &snapshot.files {
    // The loader synthesizes `<package>.$meta` from the file path; it is not stored source.
    if namespace.ends_with(".$meta") {
      continue;
    }
    units.insert(format!("ns:{namespace}"), json_fingerprint(&file.ns)?);
    for (definition, entry) in &file.defs {
      units.insert(format!("def:{namespace}/{definition}"), snapshot::definition_revision(entry)?);
    }
  }
  Ok(units)
}

fn json_fingerprint<T: Serialize>(value: &T) -> Result<String, String> {
  // Hash metadata content, not randomized HashMap iteration order. Sorting
  // only objects also preserves the order of source AST and module arrays.
  let mut canonical = serde_json::to_value(value).map_err(|error| format!("Failed to fingerprint Snapshot unit: {error}"))?;
  canonical.sort_all_objects();
  let encoded = serde_json::to_string(&canonical).map_err(|error| format!("Failed to fingerprint Snapshot unit: {error}"))?;
  let mut hasher = Md5::new();
  hasher.update(encoded.as_bytes());
  Ok(format!("md5:{}", hex::encode(hasher.finalize())))
}

fn project_fingerprint(snapshot: &Snapshot) -> Result<String, String> {
  json_fingerprint(&(&snapshot.package, &snapshot.about, &snapshot.version, &snapshot.verification))
}

/// Units whose fingerprint differs between two Snapshots, including added and removed units.
pub(crate) fn changed_units(before: &BTreeMap<String, String>, after: &BTreeMap<String, String>) -> Vec<String> {
  before
    .keys()
    .chain(after.keys())
    .collect::<BTreeSet<_>>()
    .into_iter()
    .filter(|unit| before.get(*unit) != after.get(*unit))
    .cloned()
    .collect()
}

/// Encode the pre-edit fingerprints of the touched units as a scoped revision:
/// `scope:def:app.main/f@md5:…,ns:app.main@md5:…`; a unit created by the edit is `@absent`.
pub(crate) fn scoped_revision(original: &BTreeMap<String, String>, touched: &[String]) -> String {
  let parts = touched
    .iter()
    .map(|unit| format!("{unit}@{}", original.get(unit).map(String::as_str).unwrap_or(ABSENT)))
    .collect::<Vec<_>>();
  format!("{SCOPE_PREFIX}{}", parts.join(","))
}

pub(crate) fn is_scoped_revision(revision: &str) -> bool {
  revision.starts_with(SCOPE_PREFIX)
}

fn parse_scoped_revision(revision: &str) -> Result<BTreeMap<String, Option<String>>, String> {
  let body = revision
    .strip_prefix(SCOPE_PREFIX)
    .ok_or_else(|| format!("Scoped revision must start with `{SCOPE_PREFIX}`"))?;
  let mut units = BTreeMap::new();
  for part in body.split(',').filter(|part| !part.is_empty()) {
    let (unit, fingerprint) = part
      .rsplit_once('@')
      .ok_or_else(|| format!("Scoped revision part `{part}` must be `<unit>@<fingerprint>`"))?;
    units.insert(unit.to_owned(), (fingerprint != ABSENT).then(|| fingerprint.to_owned()));
  }
  Ok(units)
}

/// Check a scoped revision against the current Snapshot units and return the guarded unit names.
pub(crate) fn check_scoped_revision(revision: &str, current: &BTreeMap<String, String>) -> Result<BTreeSet<String>, String> {
  let expected = parse_scoped_revision(revision)?;
  let conflicts = expected
    .iter()
    .filter(|(unit, fingerprint)| current.get(*unit) != fingerprint.as_ref())
    .map(|(unit, _)| unit.as_str())
    .collect::<Vec<_>>();
  if !conflicts.is_empty() {
    return Err(format!(
      "Definition conflict: {} changed since the transaction was previewed. Re-run the dry-run and review the new plan.",
      conflicts.join(", ")
    ));
  }
  Ok(expected.into_keys().collect())
}

#[cfg(test)]
mod tests {
  use super::json_fingerprint;
  use serde::{Serialize, Serializer, ser::SerializeMap};

  // Unlike a random HashMap seed, this serializer guarantees opposite object
  // orders, so the regression is deterministic on every test execution.
  struct OrderedMap<'a>(&'a [(&'a str, &'a str)]);

  impl Serialize for OrderedMap<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
      let mut map = serializer.serialize_map(Some(self.0.len()))?;
      for (key, value) in self.0 {
        map.serialize_entry(key, value)?;
      }
      map.end()
    }
  }

  #[test]
  fn fingerprints_ignore_object_order_but_preserve_values_and_array_order() {
    let forward = OrderedMap(&[("fs", "error"), ("js-ffi", "warn")]);
    let reverse = OrderedMap(&[("js-ffi", "warn"), ("fs", "error")]);
    assert_eq!(json_fingerprint(&forward).unwrap(), json_fingerprint(&reverse).unwrap());

    #[derive(Serialize)]
    struct Entry<T> {
      feature_policy: T,
    }
    assert_eq!(
      json_fingerprint(&Entry { feature_policy: forward }).unwrap(),
      json_fingerprint(&Entry { feature_policy: reverse }).unwrap()
    );
    assert_ne!(
      json_fingerprint(&OrderedMap(&[("fs", "error"), ("js-ffi", "warn")])).unwrap(),
      json_fingerprint(&OrderedMap(&[("fs", "warn"), ("js-ffi", "warn")])).unwrap()
    );
    assert_ne!(
      json_fingerprint(&["first", "second"]).unwrap(),
      json_fingerprint(&["second", "first"]).unwrap()
    );
  }
}
