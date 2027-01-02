//! Surface syntax cleanup rules: redundant do, single-expression do, hint-fn, and legacy comment nil.

use super::*;

/// Reuse structural body rules, checking actual attached coordinates rather than the synthetic function body.
pub(super) fn plan_attached_do_rewrite(
  source: &Cirru,
  namespace: &str,
  definition: &str,
  rule: &str,
) -> Result<Option<AttachedSourceRewrite>, String> {
  let mut paths = Vec::new();
  if rule == REDUNDANT_DO_RULE {
    collect_redundant_do_paths(source, &mut Vec::new(), &mut paths);
  } else {
    collect_single_expression_do_paths(source, &mut Vec::new(), &mut paths);
  }
  if paths.is_empty() {
    return Ok(None);
  }
  let wrapper = Cirru::List(vec![Cirru::leaf("fn"), Cirru::List(vec![]), source.clone()]);
  let parsed = code_to_calcit(&wrapper, namespace, definition, vec![])?;
  let usages =
    runner::preprocess::trace_source_usages(&parsed, namespace, definition, &RefCell::new(Vec::new()), &CallStackList::default())
      .map_err(|error| error.msg)?;
  for path in &paths {
    let mut wrapper_path = vec![2];
    wrapper_path.extend(path);
    if !method_source_context_is_stable(&wrapper, &wrapper_path, namespace, definition, &usages) {
      return Err(format!(
        "Cannot prove stable executable context for `do` at {}; preserve the metadata region for review.",
        format_path(path)
      ));
    }
  }
  // Redundant wrappers are spliced by their actual enclosing body. A root multi-expression do has no such parent.
  let mut targets = if rule == REDUNDANT_DO_RULE {
    paths.iter().map(|path| path[..path.len() - 1].to_vec()).collect::<Vec<_>>()
  } else {
    paths.clone()
  };
  targets.sort_by(|left, right| right.cmp(left));
  targets.dedup();
  let mut rewritten = source.clone();
  for path in targets {
    let original = navigate_to_path(&rewritten, &path)?;
    let replacement = if rule == REDUNDANT_DO_RULE {
      splice_redundant_do_children(original.clone())
    } else {
      unwrap_single_expression_do(original.clone())
    };
    replace_attached_source_tree(&mut rewritten, &path, &original, &replacement)?;
  }
  Ok(Some(AttachedSourceRewrite {
    code: rewritten,
    origin_chain: paths
      .into_iter()
      .map(|path| serde_json::json!({"kind": "resolved-attached-source", "path": format_path(&path), "rule_id": rule}))
      .collect(),
  }))
}

/// Build structural splice suggestions for redundant `do` wrappers in proven variadic bodies.
pub(super) fn plan_redundant_do_fixes(
  snapshot: &Snapshot,
  snapshot_file: &str,
  selected_definitions: &[(String, String)],
  excluded_regions: &[(String, Vec<usize>)],
) -> Result<Vec<FixSuggestion>, String> {
  let mut suggestions = Vec::new();
  for (namespace, definition) in selected_definitions {
    select_definition_entry_context(namespace, definition);
    let entry = snapshot_definition_entry(snapshot, namespace, definition, "Selected")?;
    let mut paths = Vec::new();
    collect_redundant_do_paths(&entry.code, &mut Vec::new(), &mut paths);
    let target_definition = format!("{namespace}/{definition}");
    paths.retain(|path| {
      !excluded_regions
        .iter()
        .any(|(region_definition, region_path)| region_definition == &target_definition && path.starts_with(region_path))
    });
    paths.sort_by(|left, right| right.cmp(left));
    for target_path in paths {
      let original_node = navigate_to_path(&entry.code, &target_path)?;
      let Cirru::List(ref items) = original_node else {
        continue;
      };
      let replacement_items = items.iter().skip(1).map(cirru_to_json_value).collect::<Vec<_>>();
      suggestions.push(FixSuggestion {
        rule_id: REDUNDANT_DO_RULE,
        diagnostic_code: REDUNDANT_DO_DIAGNOSTIC,
        semantic_layer: "surface",
        source_file: snapshot_file.to_owned(),
        definition: target_definition.clone(),
        path: format!("code{}", format_path(&target_path)),
        fingerprint: node_fingerprint(&original_node),
        origin_chain: vec![],
        original: quoted_json(&original_node),
        replacement: Some(serde_json::json!({
          "$type": "splice",
          "value": replacement_items,
        })),
        applicability: "machine-applicable",
        message: "Splice a redundant `do` into the surrounding variadic body; sequencing and the final-value type are unchanged."
          .to_owned(),
        target_path,
        operation: Some(FixOperation::SpliceDo),
      });
    }
  }
  Ok(suggestions)
}

/// Remove `hint-fn` forms the compiler found repeating their callback
/// context (#2636). The compiled selection records each site; a site counts
/// only when its source node still is that `hint-fn` list.
pub(super) fn plan_redundant_hint_fn_fixes(
  snapshot: &Snapshot,
  snapshot_file: &str,
  selected_definitions: &[(String, String)],
) -> Result<Vec<FixSuggestion>, String> {
  let selected: HashSet<(&str, &str)> = selected_definitions
    .iter()
    .map(|(namespace, definition)| (namespace.as_str(), definition.as_str()))
    .collect();
  let mut sites = runner::preprocess::redundant_hint_sites();
  // Later siblings first, so earlier deletions keep the remaining paths valid.
  sites.sort_by(|left, right| (&left.ns, &left.def, &right.coord).cmp(&(&right.ns, &right.def, &left.coord)));
  let mut suggestions = Vec::new();
  for site in sites {
    if !selected.contains(&(site.ns.as_str(), site.def.as_str())) {
      continue;
    }
    let Some(entry) = snapshot.files.get(&site.ns).and_then(|file| file.defs.get(&site.def)) else {
      continue;
    };
    let target_path: Vec<usize> = site.coord.iter().map(|index| usize::from(*index)).collect();
    let Ok(node) = navigate_to_path(&entry.code, &target_path) else {
      continue;
    };
    let is_fn_type = list_head(&node).is_some_and(calcit_core::calcit::CalcitSyntax::is_fn_type_head);
    let is_the_wrapper = matches!(&node, Cirru::List(items) if items.len() == 3 && matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "the"));
    if !is_fn_type && !is_the_wrapper {
      continue;
    }
    let original = node
      .format_one_liner()
      .map_err(|error| format!("Failed to format hint-fn source at {}/{}: {error}", site.ns, site.def))?;
    if is_the_wrapper {
      let Cirru::List(items) = &node else {
        unreachable!("checked by is_the_wrapper");
      };
      let replacement_node = &items[2];
      let replacement = replacement_node
        .format_one_liner()
        .map_err(|error| format!("Failed to format unwrapped `the` target at {}/{}: {error}", site.ns, site.def))?;
      suggestions.push(FixSuggestion {
        rule_id: REDUNDANT_HINT_FN_RULE,
        diagnostic_code: REDUNDANT_HINT_FN_DIAGNOSTIC,
        semantic_layer: "surface",
        source_file: snapshot_file.to_owned(),
        definition: format!("{}/{}", site.ns, site.def),
        path: format!("code{}", format_path(&target_path)),
        fingerprint: node_fingerprint(&node),
        origin_chain: vec![serde_json::json!({"kind": "compiled-callback-context"})],
        original: quoted_json(&node),
        replacement: Some(quoted_json(replacement_node)),
        applicability: "machine-applicable",
        message: "Unwrap a redundant `the (Fn ...)` that repeats the signature the callback already receives from its call context; the checked types are unchanged."
          .to_owned(),
        target_path,
        operation: Some(FixOperation::ReplaceNode { original, replacement }),
      });
    } else {
      suggestions.push(FixSuggestion {
        rule_id: REDUNDANT_HINT_FN_RULE,
        diagnostic_code: REDUNDANT_HINT_FN_DIAGNOSTIC,
        semantic_layer: "surface",
        source_file: snapshot_file.to_owned(),
        definition: format!("{}/{}", site.ns, site.def),
        path: format!("code{}", format_path(&target_path)),
        fingerprint: node_fingerprint(&node),
        origin_chain: vec![serde_json::json!({"kind": "compiled-callback-context"})],
        original: quoted_json(&node),
        replacement: None,
        applicability: "machine-applicable",
        message: "Remove a redundant `fn-type` that repeats the signature the callback already receives from its call context; the checked types are unchanged."
          .to_owned(),
        target_path,
        operation: Some(FixOperation::DeleteNode { original }),
      });
    }
  }
  Ok(suggestions)
}

/// Collect source paths in evaluation order while treating quoted trees as data.
pub(super) fn collect_redundant_do_paths(node: &Cirru, path: &mut Vec<usize>, output: &mut Vec<Vec<usize>>) {
  let Cirru::List(items) = node else {
    return;
  };
  let head = items.first().and_then(|item| match item {
    Cirru::Leaf(value) => Some(value.as_ref()),
    Cirru::List(_) => None,
  });
  if matches!(head, Some("quote" | "quasiquote")) {
    return;
  }
  let body_start = match head {
    Some("defn") => Some(3),
    Some("fn" | "let") => Some(2),
    Some("let[]" | "let{}") => Some(3),
    Some("do") => Some(1),
    _ => None,
  };
  if let Some(body_start) = body_start {
    for (index, child) in items.iter().enumerate().skip(body_start) {
      if matches!(child, Cirru::List(children) if children.len() > 1 && matches!(children.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "do"))
      {
        let mut target = path.clone();
        target.push(index);
        output.push(target);
      }
    }
  }
  for (index, child) in items.iter().enumerate() {
    path.push(index);
    collect_redundant_do_paths(child, path, output);
    path.pop();
  }
}

/// Build unwrap suggestions for `do` forms whose single payload already is one expression.
pub(super) fn plan_single_expression_do_fixes(
  snapshot: &Snapshot,
  snapshot_file: &str,
  selected_definitions: &[(String, String)],
  composed_regions: &[(String, Vec<usize>)],
  redundant_do_regions: &[(String, Vec<usize>)],
) -> Result<Vec<FixSuggestion>, String> {
  let mut suggestions = Vec::new();
  for (namespace, definition) in selected_definitions {
    select_definition_entry_context(namespace, definition);
    let entry = snapshot_definition_entry(snapshot, namespace, definition, "Selected")?;
    let mut paths = Vec::new();
    collect_single_expression_do_paths(&entry.code, &mut Vec::new(), &mut paths);
    let target_definition = format!("{namespace}/{definition}");
    paths.retain(|path| {
      !composed_regions
        .iter()
        .any(|(region_definition, region_path)| region_definition == &target_definition && path.starts_with(region_path))
        && !redundant_do_regions
          .iter()
          .any(|(region_definition, region_path)| region_definition == &target_definition && path == region_path)
    });
    paths.sort_by(|left, right| right.cmp(left));
    for target_path in paths {
      let original_node = navigate_to_path(&entry.code, &target_path)?;
      let Cirru::List(items) = &original_node else {
        continue;
      };
      let Some(replacement_node) = items.get(1) else {
        continue;
      };
      suggestions.push(FixSuggestion {
        rule_id: SINGLE_EXPRESSION_DO_RULE,
        diagnostic_code: SINGLE_EXPRESSION_DO_DIAGNOSTIC,
        semantic_layer: "surface",
        source_file: snapshot_file.to_owned(),
        definition: target_definition.clone(),
        path: format!("code{}", format_path(&target_path)),
        fingerprint: node_fingerprint(&original_node),
        origin_chain: vec![],
        original: quoted_json(&original_node),
        replacement: Some(quoted_json(replacement_node)),
        applicability: "machine-applicable",
        message: "Unwrap a single-expression `do`; evaluation count, order, failure behavior, and result type are unchanged."
          .to_owned(),
        target_path,
        operation: Some(FixOperation::SpliceDo),
      });
    }
  }
  Ok(suggestions)
}

/// Collect executable `(do expression)` paths while preserving macro and quoted data boundaries.
pub(super) fn collect_single_expression_do_paths(node: &Cirru, path: &mut Vec<usize>, output: &mut Vec<Vec<usize>>) {
  let Cirru::List(items) = node else {
    return;
  };
  let head = items.first().and_then(leaf_value);
  if matches!(head, Some("quote" | "quasiquote" | "defmacro")) {
    return;
  }
  if head == Some("do") && items.len() == 2 {
    output.push(path.clone());
  }
  for (index, child) in items.iter().enumerate() {
    path.push(index);
    collect_single_expression_do_paths(child, path, output);
    path.pop();
  }
}

/// Remove one single-expression `do` after recursively rewriting its payload.
pub(super) fn unwrap_single_expression_do(node: Cirru) -> Cirru {
  match node {
    Cirru::List(items) if items.len() == 2 && items.first().and_then(leaf_value) == Some("do") => {
      items.into_iter().nth(1).expect("single-expression do should contain one payload")
    }
    other => other,
  }
}

/// Splice direct `do` children only where the enclosing form accepts a variadic body.
pub(super) fn splice_redundant_do_children(node: Cirru) -> Cirru {
  let Cirru::List(items) = node else {
    return node;
  };
  let body_start = match items.first().and_then(leaf_value) {
    Some("defn") => Some(3),
    Some("fn" | "let") => Some(2),
    Some("let[]" | "let{}") => Some(3),
    Some("do") => Some(1),
    _ => None,
  };
  let Some(body_start) = body_start else {
    return Cirru::List(items);
  };
  let mut output = Vec::with_capacity(items.len());
  for (index, item) in items.into_iter().enumerate() {
    if index >= body_start
      && let Cirru::List(children) = &item
      && children.len() > 1
      && children.first().and_then(leaf_value) == Some("do")
    {
      output.extend(children.iter().skip(1).cloned());
    } else {
      output.push(item);
    }
  }
  Cirru::List(output)
}
