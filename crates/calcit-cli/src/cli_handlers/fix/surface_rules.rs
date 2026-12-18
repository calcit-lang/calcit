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
    if !list_head(&node).is_some_and(calcit_core::calcit::CalcitSyntax::is_fn_type_head) {
      continue;
    }
    let original = node
      .format_one_liner()
      .map_err(|error| format!("Failed to format hint-fn source at {}/{}: {error}", site.ns, site.def))?;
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
      message: "Remove a redundant `fn-type` / `hint-fn` that repeats the signature the callback already receives from its call context; the checked types are unchanged."
        .to_owned(),
      target_path,
      operation: Some(FixOperation::DeleteNode { original }),
    });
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NilExprPosition {
  Discarded,
  UnitTail,
  Value,
}

impl NilExprPosition {
  pub(super) fn allows_unit_rewrite(self) -> bool {
    matches!(self, Self::Discarded | Self::UnitTail)
  }
}

pub(super) struct LegacyCommentNilCandidate {
  pub(super) path: Vec<usize>,
  pub(super) arg_count: usize,
  pub(super) position: NilExprPosition,
  pub(super) inside_unproven_macro: bool,
}

pub(super) fn is_comment_form(node: &Cirru) -> bool {
  matches!(
    node,
    Cirru::List(items) if matches!(items.first().and_then(leaf_value), Some(";" | "calcit.core/;"))
  )
}

pub(super) fn last_executable_index(items: &[Cirru], start: usize) -> Option<usize> {
  (start..items.len()).rev().find(|&idx| !is_comment_form(&items[idx]))
}

pub(super) fn collect_nil_fix_binding_names(node: &Cirru, target: &mut HashSet<String>) {
  match node {
    Cirru::Leaf(name) => {
      let name = name.as_ref();
      if !matches!(name, "&" | "?" | "[]" | "{}") && !name.starts_with([':', '|', '"', '\'']) {
        target.insert(name.to_owned());
      }
    }
    Cirru::List(items) => {
      for item in items {
        collect_nil_fix_binding_names(item, target);
      }
    }
  }
}

pub(super) fn resolve_fix_core_head<'a>(head: Option<&'a str>, shadowed: &HashSet<String>) -> Option<&'a str> {
  let name = head?;
  if let Some(qualified) = name.strip_prefix("calcit.core/") {
    Some(qualified)
  } else if name.contains('/') || shadowed.contains(name) {
    None
  } else {
    Some(name)
  }
}

pub(super) fn namespace_shadowed_names(snapshot: &Snapshot, namespace: &str) -> Result<HashSet<String>, String> {
  let mut shadowed = HashSet::new();
  let Some(file) = snapshot.files.get(namespace) else {
    return Ok(shadowed);
  };
  shadowed.extend(file.defs.keys().cloned());
  let imports = program::extract_import_map(&file.ns.code, namespace)?;
  for (local, rule) in imports {
    let aliases_same_core = matches!(
      rule.as_ref(),
      program::ImportRule::NsReferDef(ns, def)
        if ns.as_ref() == calcit_core::calcit::CORE_NS && def.as_ref() == local.as_ref()
    );
    if !aliases_same_core {
      shadowed.insert(local.to_string());
    }
  }
  Ok(shadowed)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn collect_legacy_comment_nil_paths(
  node: &Cirru,
  path: &mut Vec<usize>,
  position: NilExprPosition,
  root_returns_unit: bool,
  allow_rewrite: bool,
  shadowed: &HashSet<String>,
  local_shadowed: &HashSet<String>,
  is_macro_head: &mut impl FnMut(&str) -> bool,
  output: &mut Vec<LegacyCommentNilCandidate>,
) {
  let Cirru::List(items) = node else {
    return;
  };
  let head = items.first().and_then(leaf_value);
  let core_head = resolve_fix_core_head(head, shadowed);

  match core_head {
    Some("quote" | "quasiquote" | "cirru-quote" | "defmacro" | ";") => (),
    Some(";nil") => {
      output.push(LegacyCommentNilCandidate {
        path: path.clone(),
        arg_count: items.len().saturating_sub(1),
        position,
        inside_unproven_macro: !allow_rewrite,
      });
    }
    Some("do") => {
      let last_exec = last_executable_index(items, 1);
      for (index, child) in items.iter().enumerate().skip(1) {
        if is_comment_form(child) {
          continue;
        }
        let child_pos = if Some(index) < last_exec {
          NilExprPosition::Discarded
        } else {
          position
        };
        path.push(index);
        collect_legacy_comment_nil_paths(
          child,
          path,
          child_pos,
          root_returns_unit,
          allow_rewrite,
          shadowed,
          local_shadowed,
          is_macro_head,
          output,
        );
        path.pop();
      }
    }
    Some("let") => {
      let mut inner_shadowed = shadowed.clone();
      let mut inner_local_shadowed = local_shadowed.clone();
      if let Some(Cirru::List(bindings)) = items.get(1) {
        for (bind_idx, binding) in bindings.iter().enumerate() {
          if let Cirru::List(pair) = binding
            && let Some(value) = pair.get(1)
          {
            path.push(1);
            path.push(bind_idx);
            path.push(1);
            collect_legacy_comment_nil_paths(
              value,
              path,
              NilExprPosition::Value,
              root_returns_unit,
              allow_rewrite,
              &inner_shadowed,
              &inner_local_shadowed,
              is_macro_head,
              output,
            );
            path.pop();
            path.pop();
            path.pop();
          }
          if let Cirru::List(pair) = binding
            && let Some(binder) = pair.first()
          {
            collect_nil_fix_binding_names(binder, &mut inner_shadowed);
            collect_nil_fix_binding_names(binder, &mut inner_local_shadowed);
          }
        }
      }
      let last_exec = last_executable_index(items, 2);
      for (index, child) in items.iter().enumerate().skip(2) {
        if is_comment_form(child) {
          continue;
        }
        let child_pos = if Some(index) < last_exec {
          NilExprPosition::Discarded
        } else {
          position
        };
        path.push(index);
        collect_legacy_comment_nil_paths(
          child,
          path,
          child_pos,
          root_returns_unit,
          allow_rewrite,
          &inner_shadowed,
          &inner_local_shadowed,
          is_macro_head,
          output,
        );
        path.pop();
      }
    }
    Some("&let") => {
      let mut inner_shadowed = shadowed.clone();
      let mut inner_local_shadowed = local_shadowed.clone();
      if let Some(Cirru::List(pair)) = items.get(1) {
        if let Some(value) = pair.get(1) {
          path.push(1);
          path.push(1);
          collect_legacy_comment_nil_paths(
            value,
            path,
            NilExprPosition::Value,
            root_returns_unit,
            allow_rewrite,
            shadowed,
            local_shadowed,
            is_macro_head,
            output,
          );
          path.pop();
          path.pop();
        }
        if let Some(binder) = pair.first() {
          collect_nil_fix_binding_names(binder, &mut inner_shadowed);
          collect_nil_fix_binding_names(binder, &mut inner_local_shadowed);
        }
      }
      let last_exec = last_executable_index(items, 2);
      for (index, child) in items.iter().enumerate().skip(2) {
        if is_comment_form(child) {
          continue;
        }
        let child_pos = if Some(index) < last_exec {
          NilExprPosition::Discarded
        } else {
          position
        };
        path.push(index);
        collect_legacy_comment_nil_paths(
          child,
          path,
          child_pos,
          root_returns_unit,
          allow_rewrite,
          &inner_shadowed,
          &inner_local_shadowed,
          is_macro_head,
          output,
        );
        path.pop();
      }
    }
    Some("let[]" | "let{}") => {
      if let Some(value) = items.get(2)
        && !is_comment_form(value)
      {
        path.push(2);
        collect_legacy_comment_nil_paths(
          value,
          path,
          NilExprPosition::Value,
          root_returns_unit,
          allow_rewrite,
          shadowed,
          local_shadowed,
          is_macro_head,
          output,
        );
        path.pop();
      }
      let mut inner_shadowed = shadowed.clone();
      let mut inner_local_shadowed = local_shadowed.clone();
      if let Some(binding_pattern) = items.get(1) {
        collect_nil_fix_binding_names(binding_pattern, &mut inner_shadowed);
        collect_nil_fix_binding_names(binding_pattern, &mut inner_local_shadowed);
      }
      let last_exec = last_executable_index(items, 3);
      for (index, child) in items.iter().enumerate().skip(3) {
        if is_comment_form(child) {
          continue;
        }
        let child_pos = if Some(index) < last_exec {
          NilExprPosition::Discarded
        } else {
          position
        };
        path.push(index);
        collect_legacy_comment_nil_paths(
          child,
          path,
          child_pos,
          root_returns_unit,
          allow_rewrite,
          &inner_shadowed,
          &inner_local_shadowed,
          is_macro_head,
          output,
        );
        path.pop();
      }
    }
    Some("defn") => {
      let mut inner_shadowed = shadowed.clone();
      let mut inner_local_shadowed = local_shadowed.clone();
      if let Some(params) = items.get(2) {
        collect_nil_fix_binding_names(params, &mut inner_shadowed);
        collect_nil_fix_binding_names(params, &mut inner_local_shadowed);
      }
      let last_exec = last_executable_index(items, 3);
      for (index, child) in items.iter().enumerate().skip(3) {
        if is_comment_form(child) {
          continue;
        }
        let child_pos = if Some(index) < last_exec {
          NilExprPosition::Discarded
        } else if path.is_empty() && root_returns_unit {
          NilExprPosition::UnitTail
        } else {
          NilExprPosition::Value
        };
        path.push(index);
        collect_legacy_comment_nil_paths(
          child,
          path,
          child_pos,
          root_returns_unit,
          allow_rewrite,
          &inner_shadowed,
          &inner_local_shadowed,
          is_macro_head,
          output,
        );
        path.pop();
      }
    }
    Some("fn") => {
      let mut inner_shadowed = shadowed.clone();
      let mut inner_local_shadowed = local_shadowed.clone();
      if let Some(params) = items.get(1) {
        collect_nil_fix_binding_names(params, &mut inner_shadowed);
        collect_nil_fix_binding_names(params, &mut inner_local_shadowed);
      }
      let last_exec = last_executable_index(items, 2);
      for (index, child) in items.iter().enumerate().skip(2) {
        if is_comment_form(child) {
          continue;
        }
        let child_pos = if Some(index) < last_exec {
          NilExprPosition::Discarded
        } else {
          NilExprPosition::Value
        };
        path.push(index);
        collect_legacy_comment_nil_paths(
          child,
          path,
          child_pos,
          root_returns_unit,
          allow_rewrite,
          &inner_shadowed,
          &inner_local_shadowed,
          is_macro_head,
          output,
        );
        path.pop();
      }
    }
    Some("when" | "when-not") => {
      let mut args = items.iter().enumerate().skip(1).filter(|(_, child)| !is_comment_form(child));
      if let Some((cond_idx, cond)) = args.next() {
        path.push(cond_idx);
        collect_legacy_comment_nil_paths(
          cond,
          path,
          NilExprPosition::Value,
          root_returns_unit,
          allow_rewrite,
          shadowed,
          local_shadowed,
          is_macro_head,
          output,
        );
        path.pop();
      }
      for (index, child) in args {
        path.push(index);
        collect_legacy_comment_nil_paths(
          child,
          path,
          NilExprPosition::Discarded,
          root_returns_unit,
          allow_rewrite,
          shadowed,
          local_shadowed,
          is_macro_head,
          output,
        );
        path.pop();
      }
    }
    Some("if") => {
      let exec_args: Vec<(usize, &Cirru)> = items
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, child)| !is_comment_form(child))
        .collect();
      for (arg_pos, (index, branch)) in exec_args.into_iter().enumerate() {
        let branch_pos = if arg_pos == 1 || arg_pos == 2 {
          position
        } else {
          NilExprPosition::Value
        };
        path.push(index);
        collect_legacy_comment_nil_paths(
          branch,
          path,
          branch_pos,
          root_returns_unit,
          allow_rewrite,
          shadowed,
          local_shadowed,
          is_macro_head,
          output,
        );
        path.pop();
      }
    }
    Some("if-not") => {
      let exec_args: Vec<(usize, &Cirru)> = items
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, child)| !is_comment_form(child))
        .collect();
      let two_arg = exec_args.len() == 2;
      for (arg_pos, (index, branch)) in exec_args.into_iter().enumerate() {
        let branch_pos = if arg_pos == 0 {
          NilExprPosition::Value
        } else if two_arg && arg_pos == 1 {
          NilExprPosition::Discarded
        } else if arg_pos <= 2 {
          position
        } else {
          NilExprPosition::Value
        };
        path.push(index);
        collect_legacy_comment_nil_paths(
          branch,
          path,
          branch_pos,
          root_returns_unit,
          allow_rewrite,
          shadowed,
          local_shadowed,
          is_macro_head,
          output,
        );
        path.pop();
      }
    }
    Some("if-let") => {
      let mut then_shadowed = shadowed.clone();
      let mut then_local_shadowed = local_shadowed.clone();
      if let Some(Cirru::List(pair)) = items.get(1) {
        if let Some(value) = pair.get(1) {
          path.push(1);
          path.push(1);
          collect_legacy_comment_nil_paths(
            value,
            path,
            NilExprPosition::Value,
            root_returns_unit,
            allow_rewrite,
            shadowed,
            local_shadowed,
            is_macro_head,
            output,
          );
          path.pop();
          path.pop();
        }
        if let Some(binder) = pair.first() {
          collect_nil_fix_binding_names(binder, &mut then_shadowed);
          collect_nil_fix_binding_names(binder, &mut then_local_shadowed);
        }
      }
      let exec_branches: Vec<(usize, &Cirru)> = items
        .iter()
        .enumerate()
        .skip(2)
        .filter(|(_, child)| !is_comment_form(child))
        .collect();
      let two_arg = exec_branches.len() == 1;
      for (branch_idx, (index, branch)) in exec_branches.into_iter().enumerate() {
        let (branch_pos, branch_shadowed, branch_local_shadowed) = if branch_idx == 0 {
          (
            if two_arg { NilExprPosition::Discarded } else { position },
            &then_shadowed,
            &then_local_shadowed,
          )
        } else if branch_idx == 1 {
          (position, shadowed, local_shadowed)
        } else {
          (NilExprPosition::Value, shadowed, local_shadowed)
        };
        path.push(index);
        collect_legacy_comment_nil_paths(
          branch,
          path,
          branch_pos,
          root_returns_unit,
          allow_rewrite,
          branch_shadowed,
          branch_local_shadowed,
          is_macro_head,
          output,
        );
        path.pop();
      }
    }
    Some("cond") => {
      for (clause_idx, clause) in items.iter().enumerate().skip(1) {
        if is_comment_form(clause) {
          continue;
        }
        let Cirru::List(pair) = clause else {
          continue;
        };
        path.push(clause_idx);
        for (item_idx, item) in pair.iter().enumerate() {
          if is_comment_form(item) {
            continue;
          }
          let item_pos = if item_idx == 1 { position } else { NilExprPosition::Value };
          path.push(item_idx);
          collect_legacy_comment_nil_paths(
            item,
            path,
            item_pos,
            root_returns_unit,
            allow_rewrite,
            shadowed,
            local_shadowed,
            is_macro_head,
            output,
          );
          path.pop();
        }
        path.pop();
      }
    }
    Some("match") => {
      if let Some(scrutinee) = items.get(1)
        && !is_comment_form(scrutinee)
      {
        path.push(1);
        collect_legacy_comment_nil_paths(
          scrutinee,
          path,
          NilExprPosition::Value,
          root_returns_unit,
          allow_rewrite,
          shadowed,
          local_shadowed,
          is_macro_head,
          output,
        );
        path.pop();
      }
      for (clause_idx, clause) in items.iter().enumerate().skip(2) {
        if is_comment_form(clause) {
          continue;
        }
        let Cirru::List(clause_items) = clause else {
          continue;
        };
        let mut clause_shadowed = shadowed.clone();
        let mut clause_local_shadowed = local_shadowed.clone();
        if let Some(pattern) = clause_items.first() {
          collect_nil_fix_binding_names(pattern, &mut clause_shadowed);
          collect_nil_fix_binding_names(pattern, &mut clause_local_shadowed);
        }
        let last_exec = last_executable_index(clause_items, 1);
        path.push(clause_idx);
        for (expr_idx, expr) in clause_items.iter().enumerate().skip(1) {
          if is_comment_form(expr) {
            continue;
          }
          let expr_pos = if Some(expr_idx) < last_exec {
            NilExprPosition::Discarded
          } else {
            position
          };
          path.push(expr_idx);
          collect_legacy_comment_nil_paths(
            expr,
            path,
            expr_pos,
            root_returns_unit,
            allow_rewrite,
            &clause_shadowed,
            &clause_local_shadowed,
            is_macro_head,
            output,
          );
          path.pop();
        }
        path.pop();
      }
    }
    _ => {
      // Unknown macros can rewrite or quote arguments such as `(capture (do (;nil) 1))`.
      // Retain nested candidates for review instead of authorizing auto-rewrites across macro boundaries.
      let child_allow_rewrite = if let Some(head_name) = head
        && !local_shadowed.contains(head_name)
        && is_macro_head(head_name)
      {
        false
      } else {
        allow_rewrite
      };
      for (index, child) in items.iter().enumerate() {
        if is_comment_form(child) {
          continue;
        }
        path.push(index);
        collect_legacy_comment_nil_paths(
          child,
          path,
          NilExprPosition::Value,
          root_returns_unit,
          child_allow_rewrite,
          shadowed,
          local_shadowed,
          is_macro_head,
          output,
        );
        path.pop();
      }
    }
  }
}

/// Replace empty `(;nil)` forms with `&unit` only in provably discarded or `Unit`-tail positions.
pub(super) fn plan_legacy_comment_nil_fixes(
  snapshot: &Snapshot,
  snapshot_file: &str,
  selected_definitions: &[(String, String)],
) -> Result<Vec<FixSuggestion>, String> {
  let mut suggestions = Vec::new();
  let unit_leaf = Cirru::leaf("&unit");
  let mut macro_head_cache = std::collections::HashMap::<(String, String), bool>::new();
  for (namespace, definition) in selected_definitions {
    select_definition_entry_context(namespace, definition);
    let entry = snapshot_definition_entry(snapshot, namespace, definition, "Selected")?;
    let root_returns_unit = matches!(
      entry.schema.as_ref(),
      CalcitTypeAnnotation::Fn(fn_annot) if matches!(fn_annot.return_type.as_ref(), CalcitTypeAnnotation::Unit)
    );
    let namespace_shadowed = namespace_shadowed_names(snapshot, namespace)?;
    let local_shadowed = HashSet::new();
    let mut is_macro_head = |head: &str| {
      let key = (namespace.clone(), head.to_owned());
      *macro_head_cache
        .entry(key)
        .or_insert_with(|| super::super::edit::definition_head_is_macro(snapshot_file, snapshot, namespace, head).unwrap_or(true))
    };
    let mut candidates = Vec::new();
    collect_legacy_comment_nil_paths(
      &entry.code,
      &mut Vec::new(),
      NilExprPosition::Value,
      root_returns_unit,
      true,
      &namespace_shadowed,
      &local_shadowed,
      &mut is_macro_head,
      &mut candidates,
    );
    candidates.sort_by(|left, right| right.path.cmp(&left.path));
    let target_definition = format!("{namespace}/{definition}");
    for candidate in candidates {
      let original_node = navigate_to_path(&entry.code, &candidate.path)?;
      let safe_rewrite = !candidate.inside_unproven_macro && candidate.arg_count == 0 && candidate.position.allows_unit_rewrite();
      let operation = if safe_rewrite {
        Some(FixOperation::ReplaceNodeWithLeaf {
          original_json_ast: cirru_to_json_value(&original_node).to_string(),
          replacement_leaf: "&unit".to_owned(),
        })
      } else {
        None
      };
      let message = if safe_rewrite {
        match candidate.position {
          NilExprPosition::Discarded => {
            "Replace empty `(;nil)` in a discarded statement position with `&unit`; control flow and result values are unchanged."
              .to_owned()
          }
          NilExprPosition::UnitTail => {
            "Replace empty `(;nil)` in a `Fn ... (-> Unit)` tail position with `&unit` so the implementation satisfies its `Unit` contract."
              .to_owned()
          }
          NilExprPosition::Value => unreachable!("checked allows_unit_rewrite"),
        }
      } else if candidate.inside_unproven_macro {
        "Cannot auto-rewrite `(;nil)` inside a macro call boundary because macro expansion may quote or consume its form; review the macro expansion and migrate manually."
          .to_owned()
      } else if candidate.arg_count > 0 {
        "Cannot auto-rewrite `(;nil …)` carrying ignored comment/expression arguments; review whether to convert arguments to `;` comments and use `&unit` or `Option :none`."
          .to_owned()
      } else {
        "Cannot prove `(;nil)` return value is discarded; choose `&unit` (if unused) or `Option :none` (if modeling absence)."
          .to_owned()
      };
      suggestions.push(FixSuggestion {
        rule_id: LEGACY_COMMENT_NIL_RULE,
        diagnostic_code: LEGACY_COMMENT_NIL_DIAGNOSTIC,
        semantic_layer: "surface",
        source_file: snapshot_file.to_owned(),
        definition: target_definition.clone(),
        path: format!("code{}", format_path(&candidate.path)),
        fingerprint: node_fingerprint(&original_node),
        origin_chain: vec![serde_json::json!({
          "kind": if safe_rewrite { "proven-discarded-comment-nil" } else { "unproven-comment-nil" },
          "position": match candidate.position {
            NilExprPosition::Discarded => "discarded",
            NilExprPosition::UnitTail => "unit-tail",
            NilExprPosition::Value => "value",
          },
          "arg_count": candidate.arg_count,
        })],
        original: quoted_json(&original_node),
        replacement: safe_rewrite.then(|| quoted_json(&unit_leaf)),
        applicability: if safe_rewrite { "machine-applicable" } else { "requires-review" },
        message,
        target_path: candidate.path,
        operation,
      });
    }
  }
  Ok(suggestions)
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
