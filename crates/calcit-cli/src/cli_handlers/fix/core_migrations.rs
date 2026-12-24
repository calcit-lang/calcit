//! Core API, nominal method, identity conversion, and JS FFI namespace migration rules.

use super::*;

/// Convert removed-data diagnostics back to guarded source-leaf replacements.
pub(super) fn plan_removed_data_api_fixes(
  options: &FixCommand,
  snapshot: &Snapshot,
  snapshot_file: &str,
  warnings: &[LocatedWarning],
) -> Result<Vec<FixSuggestion>, String> {
  let mut suggestions = BTreeMap::new();
  for warning in warnings {
    if warning.code() != Some(REMOVED_DATA_API_DIAGNOSTIC) {
      continue;
    }
    let location = warning.location();
    if options.ns.as_deref().is_some_and(|filter| location.ns.as_ref() != filter)
      || options.definition.as_deref().is_some_and(|filter| location.def.as_ref() != filter)
    {
      continue;
    }
    let Some(file) = snapshot.files.get(location.ns.as_ref()) else {
      continue;
    };
    let Some(entry) = file.defs.get(location.def.as_ref()) else {
      continue;
    };
    let Some(suggestion) = removed_data_api_source_suggestion(snapshot_file, &entry.code, warning) else {
      continue;
    };
    let key = (location.ns.to_string(), location.def.to_string(), suggestion.target_path.clone());
    insert_fix_suggestion(&mut suggestions, key, suggestion)?;
  }
  Ok(suggestions.into_values().collect())
}

/// Map an existing compiler diagnostic back to its source leaf in any source region.
pub(super) fn removed_data_api_source_suggestion(
  snapshot_file: &str,
  source: &Cirru,
  warning: &LocatedWarning,
) -> Option<FixSuggestion> {
  let location = warning.location();
  let coordinate = location.coord.iter().map(|value| usize::from(*value)).collect::<Vec<_>>();
  let (target_path, original_leaf) = resolve_fix_target(source, &coordinate)?;
  let (replacement_leaf, guidance) = migration_for_source_leaf(&original_leaf)?;
  let original_node = Cirru::leaf(original_leaf.as_str());
  let replacement = replacement_leaf.as_ref().map(|leaf| quoted_json(&Cirru::leaf(leaf.as_str())));
  let applicability = if replacement.is_some() {
    "machine-applicable"
  } else {
    "requires-review"
  };
  let message = if replacement.is_some() {
    format!("Replace `{original_leaf}` with `{guidance}`.")
  } else {
    format!("Choose the value or definition predicate for `{original_leaf}`: {guidance}.")
  };
  Some(FixSuggestion {
    rule_id: REMOVED_DATA_API_RULE,
    diagnostic_code: REMOVED_DATA_API_DIAGNOSTIC,
    semantic_layer: "surface",
    source_file: snapshot_file.to_owned(),
    definition: format!("{}/{}", location.ns, location.def),
    path: format!("code{}", format_path(&target_path)),
    fingerprint: node_fingerprint(&original_node),
    origin_chain: vec![],
    original: quoted_json(&original_node),
    replacement,
    applicability,
    message,
    target_path,
    operation: replacement_leaf.map(|replacement| FixOperation::ReplaceLeaf {
      original: original_leaf,
      replacement,
    }),
  })
}

pub(super) fn plan_removed_data_api_source(
  snapshot_file: &str,
  namespace: &str,
  definition: &str,
  source: &Cirru,
) -> Result<Vec<FixSuggestion>, String> {
  let parsed = code_to_calcit(source, namespace, definition, vec![])?;
  let warnings = RefCell::new(Vec::new());
  let usages = with_legacy_migration_mode(|| {
    runner::preprocess::trace_source_usages(&parsed, namespace, definition, &warnings, &CallStackList::default())
      .map_err(|failure| failure.msg)
  })?;
  let mut suggestions = BTreeMap::new();
  for warning in warnings.borrow().iter() {
    let location = warning.location();
    if warning.code() != Some(REMOVED_DATA_API_DIAGNOSTIC) || location.ns.as_ref() != namespace || location.def.as_ref() != definition {
      continue;
    }
    let Some(mut suggestion) = removed_data_api_source_suggestion(snapshot_file, source, warning) else {
      continue;
    };
    let call_path = suggestion.target_path.strip_suffix(&[0]).unwrap_or(&suggestion.target_path);
    if !method_source_context_is_stable(source, call_path, namespace, definition, &usages) {
      suggestion.applicability = "requires-review";
      suggestion.replacement = None;
      suggestion.operation = None;
      "The removed API reference crosses an unknown source context; review whether expansion observes its spelling."
        .clone_into(&mut suggestion.message);
    }
    let key = (namespace.to_owned(), definition.to_owned(), suggestion.target_path.clone());
    insert_fix_suggestion(&mut suggestions, key, suggestion)?;
  }
  Ok(suggestions.into_values().collect())
}

pub(super) fn preserves_constructor_argument_through_macro(origin: &str) -> bool {
  // Core bodies and validated Struct fields preserve one evaluation of each
  // payload; none consumes nested call heads as data.
  matches!(origin, "calcit.core/let" | "calcit.core/cond" | "calcit.core/%{}")
}

pub(super) fn preserves_nominal_method_call_through_macro(origin: &str) -> bool {
  // These core forms retain one executable evaluation of the nested call.
  // assert= also quotes its source for diagnostics, but never evaluates that copy.
  // loop splices its body into one generated defn and its initial values into one list.
  preserves_constructor_argument_through_macro(origin)
    || matches!(
      origin,
      "calcit.core/def" | "calcit.core/do" | "calcit.core/fn" | "calcit.core/assert=" | "calcit.core/loop"
    )
}

pub(super) fn supports_attached_migrations(rule: &str) -> bool {
  matches!(
    rule,
    REMOVED_DATA_API_RULE
      | CORE_ABSENCE_RULE
      | NAMED_ENUM_CONSTRUCTOR_RULE
      | NAMED_STRUCT_CONSTRUCTOR_RULE
      | REDUNDANT_DO_RULE
      | SINGLE_EXPRESSION_DO_RULE
  )
}

/// Apply existing source proofs to one metadata region without registering synthetic definitions.
pub(super) fn plan_attached_fixes(
  snapshot: &Snapshot,
  snapshot_file: &str,
  selected_definitions: &[(String, String)],
  selected_rules: &[&'static str],
) -> Result<Vec<FixSuggestion>, String> {
  let mut suggestions = Vec::new();
  for (namespace, definition) in selected_definitions {
    select_definition_entry_context(namespace, definition);
    let entry = &snapshot.files[namespace].defs[definition];
    let mut regions = entry
      .tests
      .iter()
      .map(|test| {
        let mut tags = test.tags.iter().map(|tag| tag.ref_str()).collect::<Vec<_>>();
        tags.sort_unstable();
        (
          format!("tests.{}", test.name),
          vec![test.code.clone()],
          Some((test.name.clone(), tags.join(","))),
        )
      })
      .collect::<Vec<_>>();
    if !entry.examples.is_empty() {
      regions.push(("examples".to_owned(), entry.examples.clone(), None));
    }
    for (region, sources, test) in regions {
      let original = if test.is_some() {
        sources[0].clone()
      } else {
        Cirru::List(sources.clone())
      };
      let mut rewritten = sources;
      let mut origins = Vec::new();
      let mut blockers = Vec::new();
      // Rules that rewrote or blocked this region; the merged suggestion is labelled from them,
      // never from the preset's first rule.
      let mut region_rules = Vec::<&'static str>::new();
      for (index, source) in rewritten.iter_mut().enumerate() {
        for rule in [REDUNDANT_DO_RULE, SINGLE_EXPRESSION_DO_RULE] {
          if !selected_rules.contains(&rule) {
            continue;
          }
          match plan_attached_do_rewrite(
            source,
            namespace,
            &format!("&calcit:fix-attached:{definition}:{region}:{index}"),
            rule,
          ) {
            Ok(Some(rewrite)) => {
              *source = rewrite.code;
              origins.extend(rewrite.origin_chain);
              region_rules.push(rule);
            }
            Ok(None) => {}
            Err(error) => {
              blockers.push(format!("{namespace}/{definition} {region}[{index}]: {error}"));
              region_rules.push(rule);
            }
          }
        }
        // Re-prove each rule against the source produced by preceding rules.
        // Subtree replacements may change coordinates or fingerprints of nested calls.
        for selected_rule in selected_rules {
          let blockers_before = blockers.len();
          let selected_rules = std::slice::from_ref(selected_rule);
          let wrapper = Cirru::List(vec![Cirru::leaf("fn"), Cirru::List(vec![]), source.clone()]);
          let synthetic_def = format!("&calcit:fix-attached:{definition}:{region}:{index}");
          let mut candidates = Vec::new();
          if selected_rules.contains(&REMOVED_DATA_API_RULE) {
            match plan_removed_data_api_source(snapshot_file, namespace, &synthetic_def, &wrapper) {
              Ok(planned) => candidates.extend(planned),
              Err(error) => blockers.push(format!("{namespace}/{definition} {region}[{index}]: {error}")),
            }
          }
          let kinds = [NominalKind::Enum, NominalKind::Struct]
            .into_iter()
            .filter(|kind| selected_rules.contains(&kind.rule_id()))
            .collect::<Vec<_>>();
          if !kinds.is_empty() {
            match plan_named_constructor_source(
              snapshot,
              snapshot_file,
              (namespace, &synthetic_def),
              &wrapper,
              &kinds,
              (false, false),
            ) {
              Ok(planned) => candidates.extend(planned),
              Err(error) => blockers.push(format!("{namespace}/{definition} {region}[{index}]: {error}")),
            }
          }
          if selected_rules.contains(&CORE_ABSENCE_RULE) {
            match absence::plan_source(snapshot, snapshot_file, namespace, &synthetic_def, &wrapper) {
              Ok(planned) => candidates.extend(planned),
              Err(error) => blockers.push(format!("{namespace}/{definition} {region}[{index}]: {error}")),
            }
          }
          if blockers.len() > blockers_before {
            region_rules.push(selected_rule);
          }
          for candidate in candidates {
            region_rules.push(candidate.rule_id);
            let Some(path) = candidate.target_path.strip_prefix(&[2]) else {
              blockers.push("Compiler suggestion points outside its attached source wrapper.".to_owned());
              continue;
            };
            match candidate.operation {
              Some(FixOperation::ReplaceNode { .. }) => {
                let original = fix_source_json_to_cirru(&candidate.original)?;
                let replacement =
                  fix_source_json_to_cirru(candidate.replacement.as_ref().ok_or("Missing attached subtree replacement")?)?;
                replace_attached_source_tree(source, path, &original, &replacement)?;
                origins.extend(candidate.origin_chain);
                origins.push(
                  serde_json::json!({"kind": "resolved-attached-source", "path": format_path(path), "rule_id": candidate.rule_id}),
                );
              }
              Some(FixOperation::ReplaceLeaf { original, replacement }) => {
                replace_attached_source_node(source, path, &original, &Cirru::leaf(replacement))?;
                origins.extend(candidate.origin_chain);
                origins.push(
                  serde_json::json!({"kind": "resolved-attached-source", "path": format_path(path), "rule_id": candidate.rule_id}),
                );
              }
              None => blockers.push(candidate.message),
              _ => return Err("Attached source proof produced an unsupported operation.".to_owned()),
            }
          }
        }
      }
      if origins.is_empty() && blockers.is_empty() {
        continue;
      }
      // One region-level operation may merge several rules; report the earliest one in the
      // selected (preset) order, while each origin entry keeps its own `rule_id`.
      let Some(rule_id) = selected_rules
        .iter()
        .copied()
        .find(|rule| region_rules.contains(rule))
        .or_else(|| region_rules.first().copied())
      else {
        return Err(format!(
          "{namespace}/{definition} {region}: attached rewrite has no contributing rule among the selected rules."
        ));
      };
      let metadata = fix_rule_metadata(rule_id);
      // Merge all alias replacements in a metadata region into one operation.
      // A blocked region is never partially rewritten or used as a test oracle.
      let safe = blockers.is_empty();
      let replacement = if test.is_some() {
        rewritten[0].clone()
      } else {
        Cirru::List(rewritten.clone())
      };
      let operation = if safe {
        let code = format_quoted_nodes(&rewritten)?;
        Some(match test {
          Some((name, tags)) => FixOperation::ReplaceTest { name, tags, code },
          None => FixOperation::ReplaceExamples { code },
        })
      } else {
        None
      };
      suggestions.push(FixSuggestion {
        rule_id: metadata.rule_id,
        diagnostic_code: metadata.diagnostic_code,
        semantic_layer: "surface",
        source_file: snapshot_file.to_owned(),
        definition: format!("{namespace}/{definition}"),
        path: region,
        fingerprint: node_fingerprint(&original),
        origin_chain: origins,
        original: quoted_json(&original),
        replacement: safe.then(|| quoted_json(&replacement)),
        applicability: if safe { "machine-applicable" } else { "requires-review" },
        message: if safe {
          "Apply proven source rewrites without changing assertions, tags, or argument evaluation.".to_owned()
        } else {
          blockers.join("; ")
        },
        target_path: vec![],
        operation,
      });
    }
  }
  Ok(suggestions)
}

/// Allow evaluated call arguments only when the reader or resolver proves their enclosing call is not an unknown macro.
pub(super) fn method_source_context_is_stable(
  code: &Cirru,
  call_path: &[usize],
  namespace: &str,
  definition: &str,
  usages: &[runner::preprocess::ResolvedSourceUsage],
) -> bool {
  (0..call_path.len()).all(|depth| {
    let Ok(Cirru::List(items)) = navigate_to_path(code, &call_path[..depth]) else {
      return false;
    };
    let Some(head) = items.first() else {
      return false;
    };
    if matches!(head, Cirru::Leaf(head) if matches!(head.as_ref(), "defn" | "defwasm-export" | "fn" | "let" | "let[]" | "do" | "if" | "cond")) {
      return true;
    }
    if matches!(
      code_to_calcit(head, namespace, definition, Vec::new()),
      Ok(Calcit::Proc(..) | Calcit::Method(..))
    ) {
      return true;
    }
    let mut head_path = call_path[..depth].to_vec();
    head_path.push(0);
    let matching = usages
      .iter()
      .filter(|usage| {
        usage.location.as_ref().is_some_and(|location| {
          location.ns.as_ref() == namespace
            && location.def.as_ref() == definition
            && location.coord.iter().map(|index| usize::from(*index)).eq(head_path.iter().copied())
        })
      })
      .collect::<Vec<_>>();
    !matching.is_empty()
      && matching.iter().all(|usage| {
        usage
          .macro_origin
          .iter()
          .all(|origin| preserves_nominal_method_call_through_macro(origin))
          && (matches!(
            program::lookup_compiled_def(&usage.target_ns, &usage.target_def).map(|compiled| compiled.kind),
            Some(program::CompiledDefKind::Fn | program::CompiledDefKind::Proc)
          ) || preserves_nominal_method_call_through_macro(&format!("{}/{}", usage.target_ns, usage.target_def)))
      })
  })
}

/// Preserve namespace qualification while resolving a removed data API migration.
pub(super) fn migration_for_source_leaf(source: &str) -> Option<(Option<String>, String)> {
  let (prefix, name) = source.rsplit_once('/').map_or(("", source), |(prefix, name)| (prefix, name));
  let migration = runner::preprocess::removed_data_api_migration(name)?;
  let replacement = migration.replacement.map(|replacement| {
    if prefix.is_empty() {
      replacement
    } else {
      format!("{prefix}/{replacement}")
    }
  });
  let guidance = replacement.clone().unwrap_or(migration.guidance);
  Some((replacement, guidance))
}
