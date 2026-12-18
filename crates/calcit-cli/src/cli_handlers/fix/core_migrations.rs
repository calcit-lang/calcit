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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CoreNominalMethod {
  pub(super) method: &'static str,
  pub(super) definition: &'static str,
  pub(super) arity: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CoreNominalMethodKind {
  Option,
  Result,
}

impl CoreNominalMethodKind {
  fn rule_id(self) -> &'static str {
    match self {
      Self::Option => CORE_OPTION_METHOD_RULE,
      Self::Result => CORE_RESULT_METHOD_RULE,
    }
  }

  fn diagnostic(self) -> &'static str {
    match self {
      Self::Option => CORE_OPTION_METHOD_DIAGNOSTIC,
      Self::Result => CORE_RESULT_METHOD_DIAGNOSTIC,
    }
  }

  fn nominal(self) -> &'static str {
    match self {
      Self::Option => "Option",
      Self::Result => "Result",
    }
  }
}

pub(super) fn core_nominal_method(name: &str, kind: CoreNominalMethodKind) -> Option<CoreNominalMethod> {
  match (kind, name.rsplit_once('/').map_or(name, |(_, definition)| definition)) {
    (CoreNominalMethodKind::Option, "option:some?") => Some(CoreNominalMethod {
      method: ".some?",
      definition: "calcit.core/option:some?",
      arity: 1,
    }),
    (CoreNominalMethodKind::Option, "option:none?") => Some(CoreNominalMethod {
      method: ".none?",
      definition: "calcit.core/option:none?",
      arity: 1,
    }),
    (CoreNominalMethodKind::Option, "option:unwrap") => Some(CoreNominalMethod {
      method: ".unwrap",
      definition: "calcit.core/option:unwrap",
      arity: 1,
    }),
    (CoreNominalMethodKind::Option, "option:unwrap-or") => Some(CoreNominalMethod {
      method: ".unwrap-or",
      definition: "calcit.core/option:unwrap-or",
      arity: 2,
    }),
    (CoreNominalMethodKind::Option, "option:map") => Some(CoreNominalMethod {
      method: ".map",
      definition: "calcit.core/option:map",
      arity: 2,
    }),
    (CoreNominalMethodKind::Option, "option:and-then") => Some(CoreNominalMethod {
      method: ".and-then",
      definition: "calcit.core/option:and-then",
      arity: 2,
    }),
    (CoreNominalMethodKind::Option, "option:or-else") => Some(CoreNominalMethod {
      method: ".or-else",
      definition: "calcit.core/option:or-else",
      arity: 2,
    }),
    (CoreNominalMethodKind::Option, "option:fold") => Some(CoreNominalMethod {
      method: ".fold",
      definition: "calcit.core/option:fold",
      arity: 3,
    }),
    (CoreNominalMethodKind::Result, "result:unwrap-or") => Some(CoreNominalMethod {
      method: ".unwrap-or",
      definition: "calcit.core/result:unwrap-or",
      arity: 2,
    }),
    (CoreNominalMethodKind::Result, "result:ok?") => Some(CoreNominalMethod {
      method: ".ok?",
      definition: "calcit.core/result:ok?",
      arity: 1,
    }),
    (CoreNominalMethodKind::Result, "result:err?") => Some(CoreNominalMethod {
      method: ".err?",
      definition: "calcit.core/result:err?",
      arity: 1,
    }),
    _ => None,
  }
}

pub(super) fn contains_core_nominal_method_candidate(node: &Cirru, kind: CoreNominalMethodKind) -> bool {
  match node {
    Cirru::Leaf(name) => core_nominal_method(name.as_ref(), kind).is_some(),
    Cirru::List(items) => items.iter().any(|item| contains_core_nominal_method_candidate(item, kind)),
  }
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

pub(super) fn rewrite_core_nominal_method_tree(
  node: &Cirru,
  path: &mut Vec<usize>,
  selected: &BTreeMap<Vec<usize>, CoreNominalMethod>,
) -> Cirru {
  let Cirru::List(items) = node else {
    return node.clone();
  };
  let rewritten = items
    .iter()
    .enumerate()
    .map(|(index, item)| {
      path.push(index);
      let rewritten = rewrite_core_nominal_method_tree(item, path, selected);
      path.pop();
      rewritten
    })
    .collect::<Vec<_>>();
  if let Some(method) = selected.get(path) {
    let mut direct = Vec::with_capacity(rewritten.len());
    direct.push(rewritten[1].clone());
    direct.push(Cirru::leaf(method.method));
    direct.extend(rewritten.into_iter().skip(2));
    Cirru::List(direct)
  } else {
    Cirru::List(rewritten)
  }
}

/// Rewrite only core helper calls whose receiver resolves to the same proven nominal method.
pub(super) fn plan_core_nominal_method_fixes(
  snapshot: &Snapshot,
  snapshot_file: &str,
  selected_definitions: &[(String, String)],
  kind: CoreNominalMethodKind,
) -> Result<Vec<FixSuggestion>, String> {
  let mut suggestions = Vec::new();
  for (namespace, definition) in selected_definitions {
    select_definition_entry_context(namespace, definition);
    let entry = snapshot_definition_entry(snapshot, namespace, definition, "Selected")?;
    suggestions.extend(plan_core_nominal_method_source(
      snapshot,
      snapshot_file,
      namespace,
      definition,
      &entry.code,
      kind,
    )?);
  }
  Ok(suggestions)
}

/// Use the same nominal receiver proof for definition and attached executable source.
pub(super) fn plan_core_nominal_method_source(
  snapshot: &Snapshot,
  snapshot_file: &str,
  namespace: &str,
  definition: &str,
  source: &Cirru,
  kind: CoreNominalMethodKind,
) -> Result<Vec<FixSuggestion>, String> {
  let mut suggestions = Vec::new();
  if list_head(source) == Some("defmacro") || !contains_core_nominal_method_candidate(source, kind) {
    return Ok(suggestions);
  }
  let mut local_bindings = HashSet::new();
  collect_potential_local_bindings(source, &mut local_bindings);
  let compiled = program::lookup_compiled_def(namespace, definition);
  let parsed = code_to_calcit(source, namespace, definition, vec![])?;
  let mut safe_calls = BTreeMap::<Vec<usize>, CoreNominalMethod>::new();
  let mut review_calls = BTreeMap::<Vec<usize>, String>::new();
  let warnings = RefCell::new(Vec::new());
  let usages = runner::preprocess::trace_source_usages(&parsed, namespace, definition, &warnings, &CallStackList::default())
    .map_err(|failure| failure.msg)?;
  let core_absent_heads = usages
    .iter()
    .filter(|usage| {
      usage.target_ns.as_ref() == "calcit.core"
        && match kind {
          CoreNominalMethodKind::Option => usage.target_def.as_ref() == "Option",
          CoreNominalMethodKind::Result => usage.target_def.as_ref() == "Result",
        }
    })
    .filter_map(|usage| usage.location.as_ref())
    .filter(|location| location.ns.as_ref() == namespace && location.def.as_ref() == definition)
    .map(|location| location.coord.iter().map(|value| usize::from(*value)).collect::<Vec<_>>())
    .collect::<HashSet<_>>();
  let (preprocessed, expressions) =
    runner::preprocess::trace_source_expressions(&parsed, namespace, definition, &RefCell::new(Vec::new()), &CallStackList::default())
      .map_err(|failure| failure.msg)?;
  for usage in usages {
    if usage.target_ns.as_ref() != "calcit.core" {
      continue;
    }
    let Some(method) = core_nominal_method(usage.target_def.as_ref(), kind) else {
      continue;
    };
    let Some(location) = usage.location else {
      continue;
    };
    if location.ns.as_ref() != namespace || location.def.as_ref() != definition {
      continue;
    }
    let leaf_path = location.coord.iter().map(|value| usize::from(*value)).collect::<Vec<_>>();
    if leaf_path.last() != Some(&0) {
      let node = navigate_to_path(source, &leaf_path)?;
      if matches!(&node, Cirru::Leaf(name) if core_nominal_method(name.as_ref(), kind) == Some(method)) {
        review_calls.insert(
          leaf_path,
          "The helper is referenced as a function value; a receiver method cannot replace it without changing its callable shape."
            .to_owned(),
        );
      }
      continue;
    }
    let Some((&0, call_path)) = leaf_path.split_last() else {
      continue;
    };
    let source_leaf = navigate_to_path(source, &leaf_path)?;
    if !matches!(&source_leaf, Cirru::Leaf(name) if core_nominal_method(name.as_ref(), kind) == Some(method)) {
      continue;
    }
    let call = navigate_to_path(source, call_path)?;
    let Cirru::List(items) = call else {
      continue;
    };
    if !usage
      .macro_origin
      .iter()
      .all(|origin| preserves_nominal_method_call_through_macro(origin))
    {
      review_calls.insert(
        call_path.to_vec(),
        format!(
          "The reference crosses macro expansion {}; review the source call manually.",
          usage.macro_origin.join(" -> ")
        ),
      );
    } else if items.len() != method.arity + 1 {
      review_calls.insert(
        call_path.to_vec(),
        format!(
          "The helper call does not have exactly {} argument(s); review this use manually.",
          method.arity
        ),
      );
    } else {
      let mut receiver_path = call_path.to_vec();
      receiver_path.push(1);
      let receiver = &items[1];
      let short_constructor_is_shadowed = matches!(receiver, Cirru::List(parts)
        if matches!(parts.first(), Some(Cirru::Leaf(name)) if name.as_ref() == kind.nominal()))
        && !core_nominal_type_is_unshadowed(snapshot, namespace, kind.nominal(), &local_bindings);
      let source_receiver = code_to_calcit(receiver, namespace, definition, vec![])?;
      // Reader shorthand is a call, not the located leaf inside that expansion.
      let direct_source_shape = !matches!(receiver, Cirru::Leaf(_)) || !matches!(source_receiver, Calcit::List(_));
      // Lowered children can inherit the source call's coordinates but not its result type.
      let inferred = runner::preprocess::unique_source_expression_at_path(&expressions, namespace, definition, &receiver_path)
        .and_then(|item| item.inferred_type.clone())
        .or_else(|| {
          compiled
            .as_ref()
            .filter(|_| direct_source_shape)
            .and_then(|compiled| {
              super::super::query::find_preprocessed_node_at_path(
                &compiled.preprocessed_code,
                source,
                namespace,
                definition,
                &receiver_path,
                matches!(receiver, Cirru::List(_)),
              )
            })
            .and_then(runner::preprocess::infer_static_type_from_expr)
        })
        .or_else(|| {
          if !direct_source_shape {
            return None;
          }
          super::super::query::find_preprocessed_node_at_path(
            &preprocessed,
            source,
            namespace,
            definition,
            &receiver_path,
            matches!(receiver, Cirru::List(_)),
          )
          .and_then(runner::preprocess::infer_static_type_from_expr)
        });
      let proven = !short_constructor_is_shadowed
        && (inferred.as_ref().is_some_and(|receiver_type| {
          let receiver_type = runner::preprocess::resolve_namespace_type_refs_for_body(receiver_type.clone(), namespace);
          let expected = format!("calcit.core/{}", kind.nominal());
          let arity = if kind == CoreNominalMethodKind::Option { 1 } else { 2 };
          let is_core_nominal = match receiver_type.as_ref() {
            CalcitTypeAnnotation::TypeRef(name, args) => name.as_ref() == expected && args.len() == arity,
            CalcitTypeAnnotation::Enum(def, args) => {
              def.definition_ref().is_some_and(|name| name.as_ref() == expected) && args.len() == arity
            }
            _ => false,
          };
          let contract = runner::preprocess::static_method_contract(receiver_type.as_ref(), method.method);
          is_core_nominal && contract.status == "proven" && contract.definition.as_deref() == Some(method.definition)
        }) || (method.method == ".unwrap-or"
          && matches!(receiver, Cirru::List(parts) if match kind {
            CoreNominalMethodKind::Option =>
              matches!(parts.as_slice(), [Cirru::Leaf(name), Cirru::Leaf(variant)]
                if matches!(name.as_ref(), "Option" | "calcit.core/Option") && variant.as_ref() == ":none"),
            CoreNominalMethodKind::Result =>
              matches!(parts.as_slice(), [Cirru::Leaf(name), Cirru::Leaf(variant), _]
                  if matches!(name.as_ref(), "Result" | "calcit.core/Result") && variant.as_ref() == ":err"),
          })
          && {
            let mut constructor_head_path = receiver_path.clone();
            constructor_head_path.push(0);
            core_absent_heads.contains(&constructor_head_path)
          }
          && {
            let mut fallback_path = call_path.to_vec();
            fallback_path.push(2);
            runner::preprocess::unique_source_expression_at_path(&expressions, namespace, definition, &fallback_path)
              .and_then(|item| item.inferred_type.clone())
              .or_else(|| {
                if matches!(&items[2], Cirru::Leaf(_)) {
                  code_to_calcit(&items[2], namespace, definition, vec![])
                    .ok()
                    .and_then(|value| runner::preprocess::infer_static_type_from_expr(&value))
                } else {
                  None
                }
              })
              .is_some_and(|fallback_type| {
                let fallback_type = runner::preprocess::resolve_namespace_type_refs_for_body(fallback_type, namespace);
                if matches!(
                  fallback_type.as_ref(),
                  CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_)
                ) {
                  return false;
                }
                let args = match kind {
                  CoreNominalMethodKind::Option => vec![fallback_type],
                  CoreNominalMethodKind::Result => {
                    let Some(error_type) = inferred.as_ref().and_then(|receiver_type| match receiver_type.as_ref() {
                      CalcitTypeAnnotation::TypeRef(name, args)
                        if name.as_ref() == "calcit.core/Result" && matches!(args.as_slice(), [_, _]) =>
                      {
                        Some(args[1].clone())
                      }
                      CalcitTypeAnnotation::Enum(def, args)
                        if def.definition_ref().is_some_and(|name| name.as_ref() == "calcit.core/Result")
                          && matches!(args.as_slice(), [_, _]) =>
                      {
                        Some(args[1].clone())
                      }
                      _ => None,
                    }) else {
                      return false;
                    };
                    vec![fallback_type, error_type]
                  }
                };
                let narrowed = CalcitTypeAnnotation::TypeRef(Arc::from(format!("calcit.core/{}", kind.nominal())), Arc::new(args));
                let contract = runner::preprocess::static_method_contract(&narrowed, method.method);
                contract.status == "proven" && contract.definition.as_deref() == Some(method.definition)
              })
          }));
      if proven {
        safe_calls.insert(call_path.to_vec(), method);
      } else {
        review_calls.insert(
          call_path.to_vec(),
          format!(
            "The receiver type {} is not proven to dispatch to the matching {} method; retain the helper until its type is explicit.",
            inferred
              .as_ref()
              .map(|annotation| annotation.to_string())
              .unwrap_or_else(|| "unknown".to_owned()),
            kind.nominal()
          ),
        );
      }
    }
  }
  for (path, message) in review_calls {
    safe_calls.remove(&path);
    let node = navigate_to_path(source, &path)?;
    suggestions.push(FixSuggestion {
      rule_id: kind.rule_id(),
      diagnostic_code: kind.diagnostic(),
      semantic_layer: "surface",
      source_file: snapshot_file.to_owned(),
      definition: format!("{namespace}/{definition}"),
      path: format!("code{}", format_path(&path)),
      fingerprint: node_fingerprint(&node),
      origin_chain: vec![],
      original: quoted_json(&node),
      replacement: None,
      applicability: "requires-review",
      message,
      target_path: path,
      operation: None,
    });
  }
  let outermost = safe_calls
    .keys()
    .filter(|path| !safe_calls.keys().any(|other| other.len() < path.len() && path.starts_with(other)))
    .cloned()
    .collect::<Vec<_>>();
  for path in outermost {
    let original = navigate_to_path(source, &path)?;
    let replacement = rewrite_core_nominal_method_tree(&original, &mut path.clone(), &safe_calls);
    let original_code = original.format_one_liner().map_err(|error| {
      format!(
        "Failed to format {} helper source at {namespace}/{definition}: {error}",
        kind.nominal()
      )
    })?;
    let replacement_code = replacement.format_one_liner().map_err(|error| {
      format!(
        "Failed to format {} method replacement at {namespace}/{definition}: {error}",
        kind.nominal()
      )
    })?;
    suggestions.push(FixSuggestion {
      rule_id: kind.rule_id(),
      diagnostic_code: kind.diagnostic(),
      semantic_layer: "surface",
      source_file: snapshot_file.to_owned(),
      definition: format!("{namespace}/{definition}"),
      path: format!("code{}", format_path(&path)),
      fingerprint: node_fingerprint(&original),
      origin_chain: vec![serde_json::json!({"kind":format!("compiler-proven-{}-method", kind.nominal().to_ascii_lowercase()),"calls":safe_calls.keys().filter(|candidate| candidate.starts_with(&path)).count()})],
      original: quoted_json(&original),
      replacement: Some(quoted_json(&replacement)),
      applicability: "machine-applicable",
      message: format!("Use the proven {} receiver method; receiver and fallback expressions stay in their original order and are evaluated once.", kind.nominal()),
      target_path: path,
      operation: Some(FixOperation::ReplaceNode {
        original: original_code,
        replacement: replacement_code,
      }),
    });
  }
  Ok(suggestions)
}

pub(super) fn supports_attached_migrations(rule: &str) -> bool {
  matches!(
    rule,
    REMOVED_DATA_API_RULE
      | CORE_OPTION_METHOD_RULE
      | CORE_RESULT_METHOD_RULE
      | CORE_IDENTITY_CONVERSION_RULE
      | JS_FFI_NAMESPACE_RULE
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
          for kind in [CoreNominalMethodKind::Option, CoreNominalMethodKind::Result] {
            if !selected_rules.contains(&kind.rule_id()) {
              continue;
            }
            match plan_core_nominal_method_source(snapshot, snapshot_file, namespace, &synthetic_def, &wrapper, kind) {
              Ok(planned) => candidates.extend(planned),
              Err(error) => blockers.push(format!("{namespace}/{definition} {region}[{index}]: {error}")),
            }
          }
          if selected_rules.contains(&CORE_IDENTITY_CONVERSION_RULE) {
            match plan_core_identity_conversion_source(snapshot, snapshot_file, namespace, &synthetic_def, &wrapper) {
              Ok(planned) => candidates.extend(planned),
              Err(error) => blockers.push(format!("{namespace}/{definition} {region}[{index}]: {error}")),
            }
          }
          if selected_rules.contains(&JS_FFI_NAMESPACE_RULE) {
            candidates.extend(plan_js_ffi_namespace_source(snapshot_file, namespace, &synthetic_def, &wrapper));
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

/// Collect complete built-in conversion calls without entering quoted source.
pub(super) fn collect_identity_conversion_calls(
  node: &Cirru,
  path: &mut Vec<usize>,
  calls: &mut Vec<(Vec<usize>, Vec<usize>, Vec<usize>)>,
) {
  let Cirru::List(items) = node else {
    return;
  };
  if matches!(items.first(), Some(Cirru::Leaf(head)) if matches!(head.as_ref(), "quote" | "quasiquote")) {
    return;
  }
  if items.len() == 2 && matches!(items.first(), Some(Cirru::Leaf(head)) if matches!(head.as_ref(), "turn-symbol" | "&turn-tag")) {
    let mut head_path = path.clone();
    head_path.push(0);
    let mut argument_path = path.clone();
    argument_path.push(1);
    calls.push((path.clone(), head_path, argument_path));
  }
  for (index, child) in items.iter().enumerate() {
    path.push(index);
    collect_identity_conversion_calls(child, path, calls);
    path.pop();
  }
}

/// Rename resolved core conversions only when the argument proves the same conversion.
pub(super) fn plan_core_identity_conversion_fixes(
  snapshot: &Snapshot,
  snapshot_file: &str,
  selected_definitions: &[(String, String)],
) -> Result<Vec<FixSuggestion>, String> {
  let mut suggestions = Vec::new();
  for (namespace, definition) in selected_definitions {
    select_definition_entry_context(namespace, definition);
    let file = snapshot
      .files
      .get(namespace)
      .ok_or_else(|| format!("Selected namespace `{namespace}` is missing from the source snapshot."))?;
    let entry = file
      .defs
      .get(definition)
      .ok_or_else(|| format!("Selected definition `{namespace}/{definition}` is missing from the source snapshot."))?;
    suggestions.extend(plan_core_identity_conversion_source(
      snapshot,
      snapshot_file,
      namespace,
      definition,
      &entry.code,
    )?);
  }
  Ok(suggestions)
}

/// Share the existing source and receiver proof with attached executable expressions.
pub(super) fn plan_core_identity_conversion_source(
  snapshot: &Snapshot,
  snapshot_file: &str,
  namespace: &str,
  definition: &str,
  source: &Cirru,
) -> Result<Vec<FixSuggestion>, String> {
  let mut suggestions = Vec::new();
  let file = snapshot
    .files
    .get(namespace)
    .ok_or_else(|| format!("Selected namespace `{namespace}` is missing from the source snapshot."))?;
  if list_head(source) == Some("defmacro") {
    return Ok(suggestions);
  }
  let mut calls = Vec::new();
  collect_identity_conversion_calls(source, &mut Vec::new(), &mut calls);
  if calls.is_empty() {
    return Ok(suggestions);
  }
  let mut local_bindings = HashSet::new();
  collect_potential_local_bindings(source, &mut local_bindings);
  let compiled = program::lookup_compiled_def(namespace, definition);
  let parsed = code_to_calcit(source, namespace, definition, vec![])?;
  let (preprocessed, expressions) =
    runner::preprocess::trace_source_expressions(&parsed, namespace, definition, &RefCell::new(Vec::new()), &CallStackList::default())
      .map_err(|failure| failure.msg)?;
  let usages =
    runner::preprocess::trace_source_usages(&parsed, namespace, definition, &RefCell::new(Vec::new()), &CallStackList::default())
      .map_err(|failure| failure.msg)?;
  for (call_path, head_path, argument_path) in calls {
    let head = navigate_to_path(source, &head_path)?;
    let Cirru::Leaf(old_name) = &head else {
      continue;
    };
    if local_bindings.contains(old_name.as_ref()) || file.defs.contains_key(old_name.as_ref()) {
      continue;
    }
    let expected_proc = match old_name.as_ref() {
      "turn-symbol" => CalcitProc::TurnSymbol,
      "&turn-tag" => CalcitProc::TurnTag,
      _ => continue,
    };
    let parsed_head = code_to_calcit(
      &head,
      namespace,
      definition,
      head_path
        .iter()
        .map(|index| u16::try_from(*index).map_err(|_| format!("Path index {index} exceeds Snapshot coordinate range")))
        .collect::<Result<Vec<_>, _>>()?,
    )?;
    if !matches!(parsed_head, Calcit::Proc(proc) if proc == expected_proc) {
      continue;
    }
    let argument = navigate_to_path(source, &argument_path)?;
    let parsed_argument = code_to_calcit(
      &argument,
      namespace,
      definition,
      argument_path
        .iter()
        .map(|index| u16::try_from(*index).map_err(|_| format!("Path index {index} exceeds Snapshot coordinate range")))
        .collect::<Result<Vec<_>, _>>()?,
    )?;
    let direct_source_shape = !matches!(argument, Cirru::Leaf(_)) || !matches!(parsed_argument, Calcit::List(_));
    let inferred = compiled
      .as_ref()
      .filter(|_| direct_source_shape)
      .and_then(|compiled| {
        super::super::query::find_preprocessed_node_at_path(
          &compiled.preprocessed_code,
          source,
          namespace,
          definition,
          &argument_path,
          matches!(argument, Cirru::List(_)),
        )
      })
      .and_then(runner::preprocess::infer_static_type_from_expr)
      .or_else(|| {
        if !direct_source_shape {
          return None;
        }
        super::super::query::find_preprocessed_node_at_path(
          &preprocessed,
          source,
          namespace,
          definition,
          &argument_path,
          matches!(argument, Cirru::List(_)),
        )
        .and_then(runner::preprocess::infer_static_type_from_expr)
      })
      .or_else(|| {
        runner::preprocess::unique_source_expression_at_path(&expressions, namespace, definition, &argument_path)
          .and_then(|item| item.inferred_type.clone())
      })
      .or_else(|| super::super::query::infer_type_at_target(&parsed_argument, None));
    let resolved = inferred
      .as_ref()
      .map(|annotation| runner::preprocess::resolve_namespace_type_refs_for_body(annotation.clone(), namespace));
    let proven_argument = resolved
      .as_ref()
      .is_some_and(|annotation| matches!(annotation.as_ref(), CalcitTypeAnnotation::String));
    if resolved.as_ref().is_some_and(|annotation| {
      !proven_argument
        && !matches!(
          annotation.as_ref(),
          CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_)
        )
    }) {
      continue;
    }
    let argument_crosses_macro = usages.iter().any(|usage| {
      let Some(location) = &usage.location else {
        return false;
      };
      location.ns.as_ref() == namespace
        && location.def.as_ref() == definition
        && location.coord.len() > argument_path.len()
        && location
          .coord
          .iter()
          .map(|index| usize::from(*index))
          .zip(argument_path.iter().copied())
          .all(|(index, expected)| index == expected)
        && (!usage.macro_origin.is_empty()
          || matches!(
            program::lookup_compiled_def(&usage.target_ns, &usage.target_def).map(|compiled| compiled.kind),
            Some(program::CompiledDefKind::Macro)
          ))
    });
    let machine_applicable =
      proven_argument && !argument_crosses_macro && method_source_context_is_stable(source, &call_path, namespace, definition, &usages);
    let new_name = match expected_proc {
      CalcitProc::TurnTag => "to-tag",
      CalcitProc::TurnSymbol => "to-symbol",
      _ => unreachable!("only supported conversions are collected"),
    };
    let replacement = format!("calcit.core/{new_name}");
    let replacement_node = Cirru::leaf(replacement.as_str());
    suggestions.push(FixSuggestion {
      rule_id: CORE_IDENTITY_CONVERSION_RULE,
      diagnostic_code: CORE_IDENTITY_CONVERSION_DIAGNOSTIC,
      semantic_layer: "surface",
      source_file: snapshot_file.to_owned(),
      definition: format!("{namespace}/{definition}"),
      path: format!("code{}", format_path(&head_path)),
      fingerprint: node_fingerprint(&head),
      origin_chain: vec![serde_json::json!({
        "kind": "resolved-core-conversion-and-argument-type",
        "old_proc": old_name.as_ref(),
        "argument_type": inferred.as_ref().map(|annotation| annotation.describe()),
        "target": format!("calcit.core/{new_name}"),
      })],
      original: quoted_json(&head),
      replacement: machine_applicable.then(|| quoted_json(&replacement_node)),
      applicability: if machine_applicable {
        "machine-applicable"
      } else {
        "requires-review"
      },
      message: if machine_applicable {
        format!("Use `{new_name}` for a proven built-in argument; both paths call the same conversion once.")
      } else if argument_crosses_macro {
        format!("The argument to `{old_name}` crosses macro expansion; review this conversion manually.")
      } else {
        format!("Cannot prove an equivalent argument and stable source context for `{old_name}`; review this conversion manually.")
      },
      target_path: head_path,
      operation: machine_applicable.then_some(FixOperation::ReplaceLeaf {
        original: old_name.to_string(),
        replacement,
      }),
    });
  }
  Ok(suggestions)
}

/// Rewrite bare JavaScript-only syntax procs (`aget`, `js-get`, `&js-object`, `js-await`, ...)
/// to explicit `calcit.js/<name>` references, skipping locals, shadowed defs, and quoted forms.
pub(super) fn plan_js_ffi_namespace_fixes(
  snapshot: &Snapshot,
  snapshot_file: &str,
  selected_definitions: &[(String, String)],
) -> Vec<FixSuggestion> {
  let mut suggestions = Vec::new();
  for (namespace, definition) in selected_definitions {
    let Some(entry) = snapshot.files.get(namespace).and_then(|file| file.defs.get(definition)) else {
      continue;
    };
    suggestions.extend(plan_js_ffi_namespace_source(snapshot_file, namespace, definition, &entry.code));
  }
  suggestions
}

pub(super) fn plan_js_ffi_namespace_source(
  snapshot_file: &str,
  namespace: &str,
  definition: &str,
  source: &Cirru,
) -> Vec<FixSuggestion> {
  let mut suggestions = Vec::new();
  let mut path = Vec::new();
  let bound = HashSet::new();
  collect_js_ffi_namespace_rewrites(source, snapshot_file, namespace, definition, &mut path, &bound, &mut suggestions);
  suggestions
}

pub(super) fn collect_js_ffi_param_bindings<'a>(node: &'a Cirru, bound: &mut HashSet<&'a str>) {
  match node {
    Cirru::Leaf(name) => {
      let text = name.as_ref();
      if !text.is_empty() && !matches!(text, "&" | "?" | "_") && !text.starts_with([':', '|', '"']) {
        bound.insert(text);
      }
    }
    Cirru::List(items) => {
      for item in items {
        collect_js_ffi_param_bindings(item, bound);
      }
    }
  }
}

pub(super) fn collect_js_ffi_namespace_rewrites<'a>(
  node: &'a Cirru,
  snapshot_file: &str,
  namespace: &str,
  definition: &str,
  path: &mut Vec<usize>,
  bound: &HashSet<&'a str>,
  suggestions: &mut Vec<FixSuggestion>,
) {
  match node {
    Cirru::Leaf(leaf) => {
      let text = leaf.as_ref();
      if calcit_core::ffi_boundary::is_js_syntax_procs(text)
        && !bound.contains(text)
        && !program::has_def_code(namespace, text)
        && program::lookup_def_target_in_import(namespace, text).is_none()
        && program::lookup_default_target_in_import(namespace, text).is_none()
      {
        let replacement = format!("{}/{text}", calcit_core::ffi_boundary::JS_FFI_NS);
        let replacement_node = Cirru::leaf(replacement.as_str());
        suggestions.push(FixSuggestion {
          rule_id: JS_FFI_NAMESPACE_RULE,
          diagnostic_code: JS_FFI_NAMESPACE_DIAGNOSTIC,
          semantic_layer: "surface",
          source_file: snapshot_file.to_owned(),
          definition: format!("{namespace}/{definition}"),
          path: format!("code{}", format_path(path)),
          fingerprint: node_fingerprint(node),
          origin_chain: vec![serde_json::json!({
            "kind": "bare-js-ffi-syntax-proc",
            "old_symbol": text,
            "target": replacement,
          })],
          original: quoted_json(node),
          replacement: Some(quoted_json(&replacement_node)),
          applicability: "machine-applicable",
          message: format!(
            "Qualify JavaScript FFI helper `{text}` as `{replacement}` so JS-only syntax stays isolated from `calcit.core`."
          ),
          target_path: path.clone(),
          operation: Some(FixOperation::ReplaceLeaf {
            original: text.to_owned(),
            replacement,
          }),
        });
      }
    }
    Cirru::List(items) => {
      let head = items.first().and_then(|item| match item {
        Cirru::Leaf(leaf) => Some(leaf.as_ref()),
        _ => None,
      });
      if matches!(
        head,
        Some(
          "quote"
            | "quasiquote"
            | "defmacro"
            | "fn-type"
            | "hint-fn"
            | "assert-type"
            | "assert-traits"
            | "defstruct"
            | "defenum"
            | "defunion"
            | "deftrait"
            | "deftype"
        )
      ) {
        return;
      }
      if head == Some("defn") && items.len() >= 4 {
        let mut inner_bound = bound.clone();
        collect_js_ffi_param_bindings(&items[2], &mut inner_bound);
        for (idx, item) in items.iter().enumerate().skip(3) {
          path.push(idx);
          collect_js_ffi_namespace_rewrites(item, snapshot_file, namespace, definition, path, &inner_bound, suggestions);
          path.pop();
        }
        return;
      }
      if head == Some("fn") && items.len() >= 3 {
        let mut inner_bound = bound.clone();
        collect_js_ffi_param_bindings(&items[1], &mut inner_bound);
        for (idx, item) in items.iter().enumerate().skip(2) {
          path.push(idx);
          collect_js_ffi_namespace_rewrites(item, snapshot_file, namespace, definition, path, &inner_bound, suggestions);
          path.pop();
        }
        return;
      }
      if matches!(head, Some("let" | "let*" | "loop")) && items.len() >= 3 {
        let mut inner_bound = bound.clone();
        if let Cirru::List(bindings) = &items[1] {
          path.push(1);
          for (pair_idx, pair) in bindings.iter().enumerate() {
            if let Cirru::List(parts) = pair
              && parts.len() >= 2
            {
              path.push(pair_idx);
              for (val_idx, val) in parts.iter().enumerate().skip(1) {
                path.push(val_idx);
                collect_js_ffi_namespace_rewrites(val, snapshot_file, namespace, definition, path, &inner_bound, suggestions);
                path.pop();
              }
              path.pop();
              collect_js_ffi_param_bindings(&parts[0], &mut inner_bound);
            }
          }
          path.pop();
        }
        for (idx, item) in items.iter().enumerate().skip(2) {
          path.push(idx);
          collect_js_ffi_namespace_rewrites(item, snapshot_file, namespace, definition, path, &inner_bound, suggestions);
          path.pop();
        }
        return;
      }
      if head == Some("&let") && items.len() >= 3 {
        let mut inner_bound = bound.clone();
        if let Cirru::List(pair) = &items[1]
          && pair.len() >= 2
        {
          path.push(1);
          for (val_idx, val) in pair.iter().enumerate().skip(1) {
            path.push(val_idx);
            collect_js_ffi_namespace_rewrites(val, snapshot_file, namespace, definition, path, &inner_bound, suggestions);
            path.pop();
          }
          path.pop();
          collect_js_ffi_param_bindings(&pair[0], &mut inner_bound);
        }
        for (idx, item) in items.iter().enumerate().skip(2) {
          path.push(idx);
          collect_js_ffi_namespace_rewrites(item, snapshot_file, namespace, definition, path, &inner_bound, suggestions);
          path.pop();
        }
        return;
      }
      for (idx, item) in items.iter().enumerate() {
        path.push(idx);
        collect_js_ffi_namespace_rewrites(item, snapshot_file, namespace, definition, path, bound, suggestions);
        path.pop();
      }
    }
  }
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
