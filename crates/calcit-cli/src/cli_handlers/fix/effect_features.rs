//! `effect-features-v1` (#2710): add the `:state` / `:io` features a
//! definition's `Fn` schema or local `fn-type` callback annotation is missing.
//!
//! The compiler records, for each typed project function and each explicit
//! local `fn-type` lambda inside its body, the effects its own body causes and
//! the project definitions / local callbacks it uses. Those features propagate
//! to callers, so the plan solves the graph to a fixpoint and adds every
//! missing feature at once instead of one layer per run.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::*;
use calcit_core::calcit::CalcitSyntax;
use calcit_core::runner::preprocess::{EffectSummary, LocalFnTypeEffectSummary};

pub(super) const EFFECT_FEATURES_RULE: &str = "effect-features-v1";
pub(super) const EFFECT_FEATURES_DIAGNOSTIC: &str = "E_STATE_FEATURE_REQUIRED";
const IO_DIAGNOSTIC: &str = "E_IO_FEATURE_REQUIRED";
const STATE_WARNING_DIAGNOSTIC: &str = "W_STATE_FEATURE_REQUIRED";
const IO_WARNING_DIAGNOSTIC: &str = "W_IO_FEATURE_REQUIRED";

/// The code of the diagnostic the checker actually reports for this
/// definition: the first added feature whose policy is not `:allow`, `:state`
/// before `:io`, as the checker walks them.
fn suggestion_diagnostic(added: &[&str]) -> &'static str {
  let reported = ["state", "io"]
    .into_iter()
    .filter(|feature| added.contains(feature))
    .find(|feature| program::configured_feature_policy(feature) != Some(calcit_core::snapshot::FeaturePolicy::Allow))
    .unwrap_or_else(|| if added.contains(&"state") { "state" } else { "io" });
  feature_diagnostic(reported)
}

/// The code the checker reports for a missing feature under the active entry
/// policy: the `W_` code when the entry relaxes it to `:warn`, otherwise the
/// `E_` code of the 0.43 default.
fn feature_diagnostic(feature: &str) -> &'static str {
  let warn = program::configured_feature_policy(feature) == Some(calcit_core::snapshot::FeaturePolicy::Warn);
  match (feature, warn) {
    ("state", false) => EFFECT_FEATURES_DIAGNOSTIC,
    ("state", true) => STATE_WARNING_DIAGNOSTIC,
    (_, false) => IO_DIAGNOSTIC,
    (_, true) => IO_WARNING_DIAGNOSTIC,
  }
}

type DefKey = (Arc<str>, Arc<str>);
type LocalKey = (DefKey, Vec<u16>);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Needs {
  state: bool,
  io: bool,
}

impl Needs {
  fn union(self, other: Needs) -> Needs {
    Needs {
      state: self.state || other.state,
      io: self.io || other.io,
    }
  }

  fn from_features(signature: &CalcitFnTypeAnnotation) -> Needs {
    Needs {
      state: signature.features.iter().any(|tag| tag.ref_str() == "state"),
      io: signature.features.iter().any(|tag| tag.ref_str() == "io"),
    }
  }

  fn from_local_declared(local: &LocalFnTypeEffectSummary) -> Needs {
    Needs {
      state: local.declared_state,
      io: local.declared_io,
    }
  }
}

fn fn_signature(schema: &CalcitTypeAnnotation) -> Option<&CalcitFnTypeAnnotation> {
  match schema {
    CalcitTypeAnnotation::Fn(signature) => Some(signature.as_ref()),
    _ => None,
  }
}

/// Rewrite only the `(:features ...)` clause of a source `(fn-type <payload>)` or
/// `(the <payload> <expr>)` node, preserving parameter/return spellings and all other
/// clauses verbatim.
/// Returns `None` (fail-closed) for non-editable payloads such as `fn-type Async`,
/// `the Async (fn ...)`, or type aliases.
fn rewrite_fn_type_node(node: &Cirru, added: &[&str]) -> Option<Cirru> {
  let Cirru::List(items) = node else {
    return None;
  };
  match items.first() {
    Some(Cirru::Leaf(name)) if items.len() == 2 && CalcitSyntax::is_fn_type_head(name.as_ref()) => {
      let updated_payload = rewrite_fn_type_payload(&items[1], added)?;
      Some(Cirru::List(vec![Cirru::Leaf(name.clone()), updated_payload]))
    }
    Some(Cirru::Leaf(name)) if items.len() == 3 && name.as_ref() == "the" => {
      let updated_payload = rewrite_fn_type_payload(&items[1], added)?;
      Some(Cirru::List(vec![Cirru::Leaf(name.clone()), updated_payload, items[2].clone()]))
    }
    _ => None,
  }
}

fn rewrite_fn_type_payload(payload: &Cirru, added: &[&str]) -> Option<Cirru> {
  let Cirru::List(items) = payload else {
    return None;
  };
  match items.first() {
    Some(Cirru::Leaf(head)) if head.as_ref() == "Fn" => {
      let mut features_clause_indices = items
        .iter()
        .enumerate()
        .skip(1)
        .filter_map(|(idx, item)| match item {
          Cirru::List(clause) if matches!(clause.first(), Some(Cirru::Leaf(tag)) if tag.as_ref() == ":features") => Some(idx),
          _ => None,
        })
        .collect::<Vec<_>>();
      if features_clause_indices.len() > 1 {
        return None;
      }
      let mut updated = items.clone();
      if let Some(clause_idx) = features_clause_indices.pop() {
        let Cirru::List(existing_clause) = &updated[clause_idx] else {
          return None;
        };
        let mut tags = BTreeSet::new();
        for item in existing_clause.iter().skip(1) {
          match item {
            Cirru::Leaf(tag) if tag.starts_with(':') => {
              tags.insert(tag.to_string());
            }
            _ => return None,
          }
        }
        for feature in added {
          tags.insert(format!(":{feature}"));
        }
        let mut next_clause = Vec::with_capacity(1 + tags.len());
        next_clause.push(Cirru::leaf(":features"));
        for tag in tags {
          next_clause.push(Cirru::Leaf(tag.into()));
        }
        updated[clause_idx] = Cirru::List(next_clause);
      } else {
        let mut tags = BTreeSet::new();
        for feature in added {
          tags.insert(format!(":{feature}"));
        }
        let mut next_clause = Vec::with_capacity(1 + tags.len());
        next_clause.push(Cirru::leaf(":features"));
        for tag in tags {
          next_clause.push(Cirru::Leaf(tag.into()));
        }
        updated.push(Cirru::List(next_clause));
      }
      Some(Cirru::List(updated))
    }
    Some(Cirru::Leaf(head)) if head.as_ref() == "quote" && items.len() == 2 => {
      let inner = rewrite_fn_type_payload(&items[1], added)?;
      Some(Cirru::List(vec![Cirru::leaf("quote"), inner]))
    }
    Some(Cirru::Leaf(head)) if head.as_ref() == "{}" => {
      let mut features_entry_indices = items
        .iter()
        .enumerate()
        .skip(1)
        .filter_map(|(idx, item)| match item {
          Cirru::List(pair) if pair.len() == 2 && matches!(pair.first(), Some(Cirru::Leaf(tag)) if tag.as_ref() == ":features") => {
            Some(idx)
          }
          _ => None,
        })
        .collect::<Vec<_>>();
      if features_entry_indices.len() > 1 {
        return None;
      }
      let mut updated = items.clone();
      if let Some(entry_idx) = features_entry_indices.pop() {
        let Cirru::List(pair) = &updated[entry_idx] else {
          return None;
        };
        let Cirru::List(set_items) = &pair[1] else {
          return None;
        };
        if !matches!(set_items.first(), Some(Cirru::Leaf(set_head)) if set_head.as_ref() == "#{}") {
          return None;
        }
        let mut tags = BTreeSet::new();
        for item in set_items.iter().skip(1) {
          match item {
            Cirru::Leaf(tag) if tag.starts_with(':') => {
              tags.insert(tag.to_string());
            }
            _ => return None,
          }
        }
        for feature in added {
          tags.insert(format!(":{feature}"));
        }
        let mut next_set = Vec::with_capacity(1 + tags.len());
        next_set.push(Cirru::leaf("#{}"));
        for tag in tags {
          next_set.push(Cirru::Leaf(tag.into()));
        }
        updated[entry_idx] = Cirru::List(vec![Cirru::leaf(":features"), Cirru::List(next_set)]);
      } else {
        let mut tags = BTreeSet::new();
        for feature in added {
          tags.insert(format!(":{feature}"));
        }
        let mut next_set = Vec::with_capacity(1 + tags.len());
        next_set.push(Cirru::leaf("#{}"));
        for tag in tags {
          next_set.push(Cirru::Leaf(tag.into()));
        }
        updated.push(Cirru::List(vec![Cirru::leaf(":features"), Cirru::List(next_set)]));
      }
      Some(Cirru::List(updated))
    }
    _ => None,
  }
}

fn slot_forbids_added(local: &LocalFnTypeEffectSummary, added: &[&str]) -> bool {
  (added.contains(&"state") && local.slot_allows_state == Some(false)) || (added.contains(&"io") && local.slot_allows_io == Some(false))
}

/// Plan schema and local `fn-type` edits from the summaries recorded while compiling the project.
pub(super) fn plan(
  options: &FixCommand,
  snapshot: &Snapshot,
  snapshot_file: &str,
  summaries: &HashMap<DefKey, EffectSummary>,
) -> Result<Vec<FixSuggestion>, String> {
  // Only editable definitions with a structured Fn schema can take features on `:schema`.
  let mut declared_defs: BTreeMap<DefKey, Needs> = BTreeMap::new();
  let mut declared_locals: BTreeMap<LocalKey, Needs> = BTreeMap::new();
  for ((ns, def), summary) in summaries {
    let Some(entry) = snapshot.files.get(ns.as_ref()).and_then(|file| file.defs.get(def.as_ref())) else {
      continue;
    };
    let key = (ns.clone(), def.clone());
    if let Some(signature) = fn_signature(entry.schema.as_ref()) {
      declared_defs.insert(key.clone(), Needs::from_features(signature));
    }
    for (coord, local_summary) in &summary.local_fn_types {
      declared_locals.insert((key.clone(), coord.clone()), Needs::from_local_declared(local_summary));
    }
  }

  let mut needed_defs = declared_defs.clone();
  let mut needed_locals = declared_locals.clone();
  loop {
    let mut changed = false;
    for (key, current) in needed_defs.clone() {
      let summary = &summaries[&key];
      let mut next = current.union(Needs {
        state: summary.state,
        io: summary.io,
      });
      for dep in &summary.deps {
        let dep_needs = match needed_defs.get(dep) {
          Some(needs) => *needs,
          // Library definitions keep the features their schema declares.
          None => fn_signature(program::lookup_def_schema(&dep.0, &dep.1).as_ref())
            .map(Needs::from_features)
            .unwrap_or_default(),
        };
        next = next.union(dep_needs);
      }
      for local_coord in &summary.local_deps {
        if let Some(local_needs) = needed_locals.get(&(key.clone(), local_coord.clone())) {
          next = next.union(*local_needs);
        }
      }
      if next != current {
        needed_defs.insert(key, next);
        changed = true;
      }
    }
    for ((key, coord), current) in needed_locals.clone() {
      let local = &summaries[&key].local_fn_types[&coord];
      let mut next = current.union(Needs {
        state: local.state,
        io: local.io,
      });
      for dep in &local.deps {
        let dep_needs = match needed_defs.get(dep) {
          Some(needs) => *needs,
          None => fn_signature(program::lookup_def_schema(&dep.0, &dep.1).as_ref())
            .map(Needs::from_features)
            .unwrap_or_default(),
        };
        next = next.union(dep_needs);
      }
      for child_coord in &local.local_deps {
        if let Some(child_needs) = needed_locals.get(&(key.clone(), child_coord.clone())) {
          next = next.union(*child_needs);
        }
      }
      if next != current {
        needed_locals.insert((key, coord), next);
        changed = true;
      }
    }
    if !changed {
      break;
    }
  }

  let mut suggestions = Vec::new();
  for (key, needs) in &needed_defs {
    let (ns, def) = key;
    if options.ns.as_deref().is_some_and(|filter| filter != ns.as_ref())
      || options.definition.as_deref().is_some_and(|filter| filter != def.as_ref())
    {
      continue;
    }
    let before = declared_defs[key];
    let mut added = Vec::new();
    if needs.state && !before.state {
      added.push("state");
    }
    if needs.io && !before.io {
      added.push("io");
    }
    if added.is_empty() {
      continue;
    }
    let entry = &snapshot.files[ns.as_ref()].defs[def.as_ref()];
    let signature = fn_signature(entry.schema.as_ref()).expect("declared holds Fn schemas only");
    let mut updated = signature.clone();
    let mut features = updated.features.as_ref().clone();
    for feature in &added {
      features.insert(cirru_edn::EdnTag::new(*feature));
    }
    updated.features = Arc::new(features);
    let original_node = schema_edn_to_source_node(&calcit_core::snapshot::schema_annotation_to_edn(entry.schema.as_ref()))?;
    let replacement_node = schema_edn_to_source_node(&calcit_core::snapshot::schema_annotation_to_edn(&CalcitTypeAnnotation::Fn(
      Arc::new(updated),
    )))?;

    let summary = &summaries[key];
    let mut origin_chain = Vec::new();
    let mut direct = BTreeSet::new();
    if summary.state && added.contains(&"state") {
      direct.insert("state");
    }
    if summary.io && added.contains(&"io") {
      direct.insert("io");
    }
    for feature in &direct {
      origin_chain.push(serde_json::json!({"kind": "direct-effect", "feature": feature}));
    }
    for dep in &summary.deps {
      let dep_needs = needed_defs.get(dep).copied().unwrap_or_else(|| {
        fn_signature(program::lookup_def_schema(&dep.0, &dep.1).as_ref())
          .map(Needs::from_features)
          .unwrap_or_default()
      });
      for (feature, flag) in [("state", dep_needs.state), ("io", dep_needs.io)] {
        if flag && added.contains(&feature) && !direct.contains(feature) {
          origin_chain.push(serde_json::json!({
            "kind": "dependency",
            "definition": format!("{}/{}", dep.0, dep.1),
            "feature": feature,
          }));
        }
      }
    }
    for local_coord in &summary.local_deps {
      let Some(local_needs) = needed_locals.get(&(key.clone(), local_coord.clone())).copied() else {
        continue;
      };
      let target_path: Vec<usize> = local_coord.iter().map(|idx| usize::from(*idx)).collect();
      for (feature, flag) in [("state", local_needs.state), ("io", local_needs.io)] {
        if flag && added.contains(&feature) && !direct.contains(feature) {
          origin_chain.push(serde_json::json!({
            "kind": "local-callback",
            "path": format!("code{}", format_path(&target_path)),
            "feature": feature,
          }));
        }
      }
    }
    let features_text = added
      .iter()
      .map(|feature| format!("`:{feature}`"))
      .collect::<Vec<_>>()
      .join(" and ");
    suggestions.push(FixSuggestion {
      rule_id: EFFECT_FEATURES_RULE,
      diagnostic_code: suggestion_diagnostic(&added),
      semantic_layer: "surface",
      source_file: snapshot_file.to_owned(),
      definition: format!("{ns}/{def}"),
      path: "schema".to_owned(),
      fingerprint: node_fingerprint(&original_node),
      origin_chain,
      original: quoted_json(&original_node),
      replacement: Some(quoted_json(&replacement_node)),
      applicability: "machine-applicable",
      message: format!(
        "Add {features_text} to the Fn schema: the body causes this effect or uses a definition that does. Callers inherit it; the checked types are unchanged."
      ),
      target_path: vec![],
      operation: Some(FixOperation::ReplaceSchema {
        code: format_schema_operation(&replacement_node)?,
      }),
    });
  }

  for ((key, coord), needs) in &needed_locals {
    let (ns, def) = key;
    if options.ns.as_deref().is_some_and(|filter| filter != ns.as_ref())
      || options.definition.as_deref().is_some_and(|filter| filter != def.as_ref())
    {
      continue;
    }
    let before = declared_locals[&(key.clone(), coord.clone())];
    let mut added = Vec::new();
    if needs.state && !before.state {
      added.push("state");
    }
    if needs.io && !before.io {
      added.push("io");
    }
    if added.is_empty() {
      continue;
    }
    let local = &summaries[key].local_fn_types[coord];
    if slot_forbids_added(local, &added) {
      continue;
    }
    let entry = &snapshot.files[ns.as_ref()].defs[def.as_ref()];
    let target_path: Vec<usize> = coord.iter().map(|idx| usize::from(*idx)).collect();
    let Ok(original_node) = navigate_to_path(&entry.code, &target_path) else {
      continue;
    };
    let Some(replacement_node) = rewrite_fn_type_node(&original_node, &added) else {
      continue;
    };
    let original = original_node
      .format_one_liner()
      .map_err(|error| format!("Failed to format fn-type source at {ns}/{def}: {error}"))?;
    let replacement = replacement_node
      .format_one_liner()
      .map_err(|error| format!("Failed to format rewritten fn-type source at {ns}/{def}: {error}"))?;

    let mut origin_chain = Vec::new();
    let mut direct = BTreeSet::new();
    if local.state && added.contains(&"state") {
      direct.insert("state");
    }
    if local.io && added.contains(&"io") {
      direct.insert("io");
    }
    for feature in &direct {
      origin_chain.push(serde_json::json!({"kind": "direct-effect", "feature": feature}));
    }
    for dep in &local.deps {
      let dep_needs = needed_defs.get(dep).copied().unwrap_or_else(|| {
        fn_signature(program::lookup_def_schema(&dep.0, &dep.1).as_ref())
          .map(Needs::from_features)
          .unwrap_or_default()
      });
      for (feature, flag) in [("state", dep_needs.state), ("io", dep_needs.io)] {
        if flag && added.contains(&feature) && !direct.contains(feature) {
          origin_chain.push(serde_json::json!({
            "kind": "dependency",
            "definition": format!("{}/{}", dep.0, dep.1),
            "feature": feature,
          }));
        }
      }
    }
    for child_coord in &local.local_deps {
      let Some(child_needs) = needed_locals.get(&(key.clone(), child_coord.clone())).copied() else {
        continue;
      };
      let child_path: Vec<usize> = child_coord.iter().map(|idx| usize::from(*idx)).collect();
      for (feature, flag) in [("state", child_needs.state), ("io", child_needs.io)] {
        if flag && added.contains(&feature) && !direct.contains(feature) {
          origin_chain.push(serde_json::json!({
            "kind": "local-callback",
            "path": format!("code{}", format_path(&child_path)),
            "feature": feature,
          }));
        }
      }
    }
    let features_text = added
      .iter()
      .map(|feature| format!("`:{feature}`"))
      .collect::<Vec<_>>()
      .join(" and ");
    suggestions.push(FixSuggestion {
      rule_id: EFFECT_FEATURES_RULE,
      diagnostic_code: suggestion_diagnostic(&added),
      semantic_layer: "surface",
      source_file: snapshot_file.to_owned(),
      definition: format!("{ns}/{def}"),
      path: format!("code{}", format_path(&target_path)),
      fingerprint: node_fingerprint(&original_node),
      origin_chain,
      original: quoted_json(&original_node),
      replacement: Some(quoted_json(&replacement_node)),
      applicability: "machine-applicable",
      message: format!(
        "Add {features_text} to the local `fn-type`: the callback body causes this effect or uses a definition that does; the checked parameter and return types are unchanged."
      ),
      target_path,
      operation: Some(FixOperation::ReplaceNode { original, replacement }),
    });
  }

  Ok(suggestions)
}

#[cfg(test)]
mod tests {
  use super::rewrite_fn_type_node;
  use cirru_parser::Cirru;

  fn parse_one(expr: &str) -> Cirru {
    cirru_parser::parse(expr)
      .expect("parse cirru expr")
      .into_iter()
      .next()
      .expect("single cirru expr")
  }

  fn rewrite(expr: &str, added: &[&str]) -> Option<Cirru> {
    rewrite_fn_type_node(&parse_one(expr), added)
  }

  #[test]
  fn rewrites_compact_fn_type_adding_and_merging_features() {
    assert_eq!(
      rewrite("fn-type $ Fn String (-> Unit)", &["state", "io"]),
      Some(parse_one("fn-type $ Fn String (-> Unit) (:features :io :state)"))
    );
    assert_eq!(
      rewrite("fn-type $ Fn String (-> Unit) (:features :io)", &["state"]),
      Some(parse_one("fn-type $ Fn String (-> Unit) (:features :io :state)"))
    );
    assert_eq!(
      rewrite("fn-type $ Fn String (-> Unit) (:features :js-ffi) (:async true)", &["io"]),
      Some(parse_one("fn-type $ Fn String (-> Unit) (:features :io :js-ffi) (:async true)"))
    );
    assert_eq!(
      rewrite("fn-type $ quote $ Fn String (-> Unit)", &["io"]),
      Some(parse_one("fn-type $ quote $ Fn String (-> Unit) (:features :io)"))
    );
    assert_eq!(
      rewrite("fn-type $ {} (:args ([] 'String)) (:return 'Unit)", &["state"]),
      Some(parse_one(
        "fn-type $ {} (:args ([] 'String)) (:return 'Unit) (:features (#{} :state))"
      ))
    );
  }

  #[test]
  fn rewrites_the_fn_type_adding_and_merging_features() {
    assert_eq!(
      rewrite("the (Fn String (-> Unit)) $ fn (s) (println s)", &["io"]),
      Some(parse_one("the (Fn String (-> Unit) (:features :io)) $ fn (s) (println s)"))
    );
    assert_eq!(
      rewrite("the (Fn String (-> Unit) (:features :io)) $ fn (s) (println s)", &["state"]),
      Some(parse_one("the (Fn String (-> Unit) (:features :io :state)) $ fn (s) (println s)"))
    );
    assert_eq!(
      rewrite(
        "the (Fn String (-> Unit) (:features :js-ffi) (:async true)) $ fn (s) (println s)",
        &["io"]
      ),
      Some(parse_one(
        "the (Fn String (-> Unit) (:features :io :js-ffi) (:async true)) $ fn (s) (println s)"
      ))
    );
  }

  #[test]
  fn rewrite_fn_type_fails_closed_for_non_editable_forms() {
    assert_eq!(rewrite("fn-type Async", &["io"]), None);
    assert_eq!(rewrite("fn-type MyCallbackAlias", &["io"]), None);
    assert_eq!(rewrite("the Async $ fn () (println |hi)", &["io"]), None);
    assert_eq!(rewrite("the MyCallbackAlias $ fn (x) x", &["io"]), None);
    assert_eq!(rewrite("assert-type x String", &["io"]), None);
    assert_eq!(rewrite("fn-type $ Fn String (-> Unit) (:features not-a-tag)", &["io"]), None);
  }
}
