//! Semantic definition rename and value-to-zero-arg-fn refactor planners.

use super::*;

/// Build stable warning identities while treating the renamed declaration as the same source owner.
pub(super) fn semantic_rename_warning_identities(
  warnings: &[LocatedWarning],
  target_ns: &str,
  old_name: &str,
  new_name: &str,
) -> Vec<String> {
  let old_target = format!("{target_ns}/{old_name}");
  let new_target = format!("{target_ns}/{new_name}");
  let normalize_text = |text: &str| text.replace(&old_target, "<rename-target>").replace(&new_target, "<rename-target>");
  let mut identities = warnings
    .iter()
    .map(|warning| {
      let mut value = warning.as_json();
      if let Some(message) = value.get_mut("message")
        && let Some(text) = message.as_str()
      {
        *message = Value::String(normalize_text(text));
      }
      if let Some(hint) = value.get_mut("hint")
        && let Some(text) = hint.as_str()
      {
        *hint = Value::String(normalize_text(text));
      }
      if value.pointer("/location/ns").and_then(Value::as_str) == Some(target_ns)
        && matches!(value.pointer("/location/def").and_then(Value::as_str), Some(name) if name == old_name || name == new_name)
        && let Some(definition) = value.pointer_mut("/location/def")
      {
        *definition = Value::String("<rename-target>".to_owned());
      }
      serde_json::to_string(&value).expect("warning identity must serialize")
    })
    .collect::<Vec<_>>();
  identities.sort();
  identities
}

pub(super) fn plan_definition_rename(
  options: &FixCommand,
  snapshot: &Snapshot,
  snapshot_file: &str,
  project_definitions: &[(String, String)],
) -> Result<Vec<FixSuggestion>, String> {
  let target_ns = options.ns.as_deref().expect("semantic rename requires namespace");
  let old_name = options.definition.as_deref().expect("semantic rename requires definition");
  let new_name = options.replacement_name.as_deref().expect("semantic rename requires replacement");
  let target_file = snapshot
    .files
    .get(target_ns)
    .ok_or_else(|| format!("Semantic rename namespace `{target_ns}` is not an editable project namespace."))?;
  if !target_file.defs.contains_key(old_name) {
    if target_file.defs.contains_key(new_name) {
      if std::env::var("CALCIT_FIX_VALIDATE_ONLY").as_deref() == Ok("1") {
        validate_no_stale_attached_references(snapshot, project_definitions, target_ns, old_name, new_name)?;
      }
      return Ok(vec![]);
    }
    return Err(format!("Semantic rename source `{target_ns}/{old_name}` does not exist."));
  }
  if target_file.defs.contains_key(new_name) {
    return Err(format!("Semantic rename destination `{target_ns}/{new_name}` already exists."));
  }

  let warnings = RefCell::new(Vec::new());
  let mut resolved = BTreeMap::<(String, String, Vec<usize>), (String, Vec<String>)>::new();
  let mut attached_suggestions = Vec::new();
  let mut blockers = Vec::new();
  for (owner_ns, owner_def) in project_definitions {
    let entry = snapshot_definition_entry(snapshot, owner_ns, owner_def, "Project")?;
    if list_head(&entry.code) == Some("defmacro") && cirru_contains_target_reference(&entry.code, owner_ns, target_ns, old_name) {
      blockers.push(format!(
        "{owner_ns}/{owner_def}: macro source may produce `{target_ns}/{old_name}` and cannot be rewritten from expanded output"
      ));
    }
    if quoted_region_contains_target_reference(&entry.code, owner_ns, target_ns, old_name) {
      blockers.push(format!(
        "{owner_ns}/{owner_def}: quoted source contains `{target_ns}/{old_name}` and may be consumed dynamically"
      ));
    }
    for (index, test) in entry.tests.iter().enumerate() {
      if !cirru_contains_target_reference(&test.code, owner_ns, target_ns, old_name) {
        continue;
      }
      let source_label = format!("{owner_ns}/{owner_def}#{}", test.name);
      match plan_attached_source_rewrite(
        &test.code,
        owner_ns,
        &format!("&calcit:rename-test:{owner_def}:{index}"),
        &source_label,
        target_ns,
        old_name,
        new_name,
      ) {
        Ok(Some(rewrite)) => {
          let mut tag_names = test.tags.iter().map(|tag| tag.ref_str()).collect::<Vec<_>>();
          tag_names.sort_unstable();
          attached_suggestions.push(FixSuggestion {
            rule_id: RENAME_DEFINITION_RULE,
            diagnostic_code: RENAME_DEFINITION_DIAGNOSTIC,
            semantic_layer: "surface",
            source_file: snapshot_file.to_owned(),
            definition: format!("{owner_ns}/{owner_def}"),
            path: format!("tests.{}", test.name),
            fingerprint: node_fingerprint(&test.code),
            origin_chain: rewrite.origin_chain,
            original: quoted_json(&test.code),
            replacement: Some(quoted_json(&rewrite.code)),
            applicability: "machine-applicable",
            message: format!("Rewrite compiler-resolved references in definition-attached test `{}`.", test.name),
            target_path: vec![],
            operation: Some(FixOperation::ReplaceTest {
              name: test.name.clone(),
              tags: tag_names.join(","),
              code: format_quoted_nodes(std::slice::from_ref(&rewrite.code))?,
            }),
          });
        }
        Ok(None) => {}
        Err(error) => blockers.push(error),
      }
    }
    let mut rewritten_examples = entry.examples.clone();
    let mut example_origins = Vec::new();
    let mut changed_examples = Vec::new();
    for (index, example) in entry.examples.iter().enumerate() {
      if !cirru_contains_target_reference(example, owner_ns, target_ns, old_name) {
        continue;
      }
      let source_label = format!("{owner_ns}/{owner_def} example {index}");
      match plan_attached_source_rewrite(
        example,
        owner_ns,
        &format!("&calcit:rename-example:{owner_def}:{index}"),
        &source_label,
        target_ns,
        old_name,
        new_name,
      ) {
        Ok(Some(rewrite)) => {
          rewritten_examples[index] = rewrite.code;
          example_origins.extend(rewrite.origin_chain);
          changed_examples.push(index);
        }
        Ok(None) => {}
        Err(error) => blockers.push(error),
      }
    }
    if !changed_examples.is_empty() {
      let original_examples = Cirru::List(entry.examples.clone());
      let replacement_examples = Cirru::List(rewritten_examples.clone());
      attached_suggestions.push(FixSuggestion {
        rule_id: RENAME_DEFINITION_RULE,
        diagnostic_code: RENAME_DEFINITION_DIAGNOSTIC,
        semantic_layer: "surface",
        source_file: snapshot_file.to_owned(),
        definition: format!("{owner_ns}/{owner_def}"),
        path: "examples".to_owned(),
        fingerprint: node_fingerprint(&original_examples),
        origin_chain: example_origins,
        original: quoted_json(&original_examples),
        replacement: Some(quoted_json(&replacement_examples)),
        applicability: "machine-applicable",
        message: format!("Rewrite compiler-resolved references in examples at indices {changed_examples:?}."),
        target_path: vec![],
        operation: Some(FixOperation::ReplaceExamples {
          code: format_quoted_nodes(&rewritten_examples)?,
        }),
      });
    }
    let (rewritten_annotation, replacement_count) =
      rewrite_loaded_schema_type_references(entry.schema.clone(), owner_ns, target_ns, old_name, new_name)?;
    if replacement_count > 0 {
      let schema_edn = calcit_core::snapshot::schema_annotation_to_edn(entry.schema.as_ref());
      let rewritten_schema = calcit_core::snapshot::schema_annotation_to_edn(rewritten_annotation.as_ref());
      let original_node = schema_edn_to_source_node(&schema_edn)?;
      let replacement_node = schema_edn_to_source_node(&rewritten_schema)?;
      attached_suggestions.push(FixSuggestion {
        rule_id: RENAME_DEFINITION_RULE,
        diagnostic_code: RENAME_DEFINITION_DIAGNOSTIC,
        semantic_layer: "surface",
        source_file: snapshot_file.to_owned(),
        definition: format!("{owner_ns}/{owner_def}"),
        path: "schema".to_owned(),
        fingerprint: node_fingerprint(&original_node),
        origin_chain: vec![serde_json::json!({
          "kind": "resolved-schema-type",
          "target": format!("{target_ns}/{old_name}"),
          "occurrences": replacement_count,
        })],
        original: quoted_json(&original_node),
        replacement: Some(quoted_json(&replacement_node)),
        applicability: "machine-applicable",
        message: format!("Rewrite {replacement_count} compiler-loaded schema type reference(s) to `{target_ns}/{new_name}`."),
        target_path: vec![],
        operation: Some(FixOperation::ReplaceSchema {
          code: format_schema_operation(&replacement_node)?,
        }),
      });
    }
    let usages = runner::preprocess::trace_definition_source_usages(owner_ns, owner_def, &warnings, &CallStackList::default())
      .map_err(|failure| failure.msg)?;
    for usage in usages {
      if usage.target_ns.as_ref() != target_ns || usage.target_def.as_ref() != old_name {
        continue;
      }
      if !usage.macro_origin.is_empty() {
        blockers.push(format!(
          "{owner_ns}/{owner_def}: target reference is produced across macro boundary {}",
          usage.macro_origin.join(" -> ")
        ));
        continue;
      }
      let Some(location) = usage.location else {
        blockers.push(format!(
          "{owner_ns}/{owner_def}: compiler resolved a target reference without a source coordinate"
        ));
        continue;
      };
      if location.ns.as_ref() != owner_ns || location.def.as_ref() != owner_def {
        blockers.push(format!(
          "{owner_ns}/{owner_def}: target reference points outside its editable source ({location})"
        ));
        continue;
      }
      let path = location.coord.iter().map(|value| usize::from(*value)).collect::<Vec<_>>();
      let entry = snapshot_definition_entry(snapshot, owner_ns, owner_def, "Traced")?;
      let node = navigate_to_path(&entry.code, &path)?;
      let Cirru::Leaf(source_leaf) = node else {
        blockers.push(format!(
          "{owner_ns}/{owner_def}{}: resolved reference is not a source leaf",
          format_path(&path)
        ));
        continue;
      };
      let replacement = if let Some((prefix, source_name)) = source_leaf.rsplit_once('/') {
        if source_name != old_name {
          blockers.push(format!(
            "{owner_ns}/{owner_def}{}: resolved leaf `{source_leaf}` does not name `{old_name}`",
            format_path(&path)
          ));
          continue;
        }
        format!("{prefix}/{new_name}")
      } else if source_leaf.as_ref() == old_name {
        format!("{target_ns}/{new_name}")
      } else {
        blockers.push(format!(
          "{owner_ns}/{owner_def}{}: resolved leaf `{source_leaf}` does not name `{old_name}`",
          format_path(&path)
        ));
        continue;
      };
      resolved.insert(
        (owner_ns.clone(), owner_def.clone(), path),
        (source_leaf.to_string(), vec![replacement]),
      );
    }
  }
  if !blockers.is_empty() {
    blockers.sort();
    blockers.dedup();
    return Err(format!(
      "Semantic rename `{target_ns}/{old_name}` is not provably source-editable; no changes were written:\n- {}",
      blockers.join("\n- ")
    ));
  }

  let mut suggestions = Vec::new();
  suggestions.extend(attached_suggestions);
  for ((owner_ns, owner_def, target_path), (original_leaf, replacements)) in resolved {
    let replacement = replacements.into_iter().next().expect("one deterministic replacement");
    let original_node = Cirru::leaf(original_leaf.as_str());
    let replacement_node = Cirru::leaf(replacement.as_str());
    suggestions.push(FixSuggestion {
      rule_id: RENAME_DEFINITION_RULE,
      diagnostic_code: RENAME_DEFINITION_DIAGNOSTIC,
      semantic_layer: "surface",
      source_file: snapshot_file.to_owned(),
      definition: format!("{owner_ns}/{owner_def}"),
      path: format!("code{}", format_path(&target_path)),
      fingerprint: node_fingerprint(&original_node),
      origin_chain: vec![serde_json::json!({"kind": "resolved-definition", "target": format!("{target_ns}/{old_name}")})],
      original: quoted_json(&original_node),
      replacement: Some(quoted_json(&replacement_node)),
      applicability: "machine-applicable",
      message: format!("Rewrite the compiler-resolved reference to `{target_ns}/{new_name}`."),
      target_path,
      operation: Some(FixOperation::ReplaceLeaf {
        original: original_leaf,
        replacement,
      }),
    });
  }

  suggestions.extend(plan_referred_import_removals(
    snapshot,
    snapshot_file,
    target_ns,
    old_name,
    new_name,
  )?);

  let target_entry = target_file.defs.get(old_name).expect("checked semantic rename source");
  let (renamed_code, declaration_changed) =
    super::super::edit::rename_definition_declaration(snapshot_file, snapshot, target_ns, &target_entry.code, old_name, new_name)?;
  let message = if declaration_changed {
    format!("Rename the definition and declaration to `{target_ns}/{new_name}`.")
  } else {
    format!("Rename the definition key to `{target_ns}/{new_name}`.")
  };
  suggestions.push(FixSuggestion {
    rule_id: RENAME_DEFINITION_RULE,
    diagnostic_code: RENAME_DEFINITION_DIAGNOSTIC,
    semantic_layer: "surface",
    source_file: snapshot_file.to_owned(),
    definition: format!("{target_ns}/{old_name}"),
    path: "definition".to_owned(),
    fingerprint: node_fingerprint(&target_entry.code),
    origin_chain: vec![serde_json::json!({"kind": "definition", "target": format!("{target_ns}/{old_name}")})],
    original: quoted_json(&target_entry.code),
    replacement: Some(quoted_json(&renamed_code)),
    applicability: "machine-applicable",
    message,
    target_path: vec![],
    operation: Some(FixOperation::RenameDefinition {
      new_name: new_name.to_owned(),
    }),
  });
  Ok(suggestions)
}

pub(super) fn plan_value_to_zero_arg_fn(
  options: &FixCommand,
  snapshot: &Snapshot,
  snapshot_file: &str,
  project_definitions: &[(String, String)],
) -> Result<Vec<FixSuggestion>, String> {
  let target_ns = options.ns.as_deref().expect("value refactor requires namespace");
  let target_def = options.definition.as_deref().expect("value refactor requires definition");
  let target_entry = snapshot
    .files
    .get(target_ns)
    .and_then(|file| file.defs.get(target_def))
    .ok_or_else(|| format!("Semantic refactor source `{target_ns}/{target_def}` does not exist."))?;
  let Cirru::List(target_items) = &target_entry.code else {
    return Err(format!(
      "Semantic refactor source `{target_ns}/{target_def}` is not a definition form."
    ));
  };
  let target_head = target_items.first().and_then(leaf_value);
  if target_head == Some("defn") && matches!(target_items.get(2), Some(Cirru::List(args)) if args.is_empty()) {
    if std::env::var("CALCIT_FIX_VALIDATE_ONLY").as_deref() == Ok("1") {
      validate_zero_arg_value_refactor(snapshot, project_definitions, target_ns, target_def)?;
    }
    return Ok(vec![]);
  }
  if target_head != Some("def") || target_items.len() != 3 || !target_items.get(1).is_some_and(|name| name.eq_leaf(target_def)) {
    return Err(format!(
      "Fix rule `{VALUE_TO_ZERO_ARG_FN_RULE}` requires `{target_ns}/{target_def}` to be an exact `(def {target_def} value)` form."
    ));
  }

  let warnings = RefCell::new(Vec::new());
  let mut suggestions = Vec::new();
  let mut blockers = Vec::new();
  for (owner_ns, owner_def) in project_definitions {
    let entry = snapshot_definition_entry(snapshot, owner_ns, owner_def, "Project")?;
    let direct_macro_reference =
      list_head(&entry.code) == Some("defmacro") && cirru_contains_target_reference(&entry.code, owner_ns, target_ns, target_def);
    if direct_macro_reference {
      blockers.push(format!(
        "{owner_ns}/{owner_def}: macro source may produce `{target_ns}/{target_def}` and cannot be converted as a runtime value read"
      ));
    }
    if quoted_region_contains_target_reference(&entry.code, owner_ns, target_ns, target_def) {
      blockers.push(format!(
        "{owner_ns}/{owner_def}: quoted source contains `{target_ns}/{target_def}` and may be consumed dynamically"
      ));
    }

    for (index, test) in entry.tests.iter().enumerate() {
      if !cirru_contains_target_reference(&test.code, owner_ns, target_ns, target_def) {
        continue;
      }
      let source_label = format!("{owner_ns}/{owner_def}#{}", test.name);
      match plan_attached_value_call_rewrite(
        &test.code,
        owner_ns,
        &format!("&calcit:value-to-fn-test:{owner_def}:{index}"),
        &source_label,
        target_ns,
        target_def,
      ) {
        Ok(Some(rewrite)) => {
          let mut tag_names = test.tags.iter().map(|tag| tag.ref_str()).collect::<Vec<_>>();
          tag_names.sort_unstable();
          suggestions.push(FixSuggestion {
            rule_id: VALUE_TO_ZERO_ARG_FN_RULE,
            diagnostic_code: VALUE_TO_ZERO_ARG_FN_DIAGNOSTIC,
            semantic_layer: "surface",
            source_file: snapshot_file.to_owned(),
            definition: format!("{owner_ns}/{owner_def}"),
            path: format!("tests.{}", test.name),
            fingerprint: node_fingerprint(&test.code),
            origin_chain: rewrite.origin_chain,
            original: quoted_json(&test.code),
            replacement: Some(quoted_json(&rewrite.code)),
            applicability: "machine-applicable",
            message: format!("Call the converted zero-argument function from attached test `{}`.", test.name),
            target_path: vec![],
            operation: Some(FixOperation::ReplaceTest {
              name: test.name.clone(),
              tags: tag_names.join(","),
              code: format_quoted_nodes(std::slice::from_ref(&rewrite.code))?,
            }),
          });
        }
        Ok(None) => {}
        Err(error) => blockers.push(error),
      }
    }

    let mut rewritten_examples = entry.examples.clone();
    let mut example_origins = Vec::new();
    let mut changed_examples = Vec::new();
    for (index, example) in entry.examples.iter().enumerate() {
      if !cirru_contains_target_reference(example, owner_ns, target_ns, target_def) {
        continue;
      }
      let source_label = format!("{owner_ns}/{owner_def} example {index}");
      match plan_attached_value_call_rewrite(
        example,
        owner_ns,
        &format!("&calcit:value-to-fn-example:{owner_def}:{index}"),
        &source_label,
        target_ns,
        target_def,
      ) {
        Ok(Some(rewrite)) => {
          rewritten_examples[index] = rewrite.code;
          example_origins.extend(rewrite.origin_chain);
          changed_examples.push(index);
        }
        Ok(None) => {}
        Err(error) => blockers.push(error),
      }
    }
    if !changed_examples.is_empty() {
      let original_examples = Cirru::List(entry.examples.clone());
      let replacement_examples = Cirru::List(rewritten_examples.clone());
      suggestions.push(FixSuggestion {
        rule_id: VALUE_TO_ZERO_ARG_FN_RULE,
        diagnostic_code: VALUE_TO_ZERO_ARG_FN_DIAGNOSTIC,
        semantic_layer: "surface",
        source_file: snapshot_file.to_owned(),
        definition: format!("{owner_ns}/{owner_def}"),
        path: "examples".to_owned(),
        fingerprint: node_fingerprint(&original_examples),
        origin_chain: example_origins,
        original: quoted_json(&original_examples),
        replacement: Some(quoted_json(&replacement_examples)),
        applicability: "machine-applicable",
        message: format!("Call the converted zero-argument function from examples at indices {changed_examples:?}."),
        target_path: vec![],
        operation: Some(FixOperation::ReplaceExamples {
          code: format_quoted_nodes(&rewritten_examples)?,
        }),
      });
    }

    let (_, schema_reference_count) =
      rewrite_loaded_schema_type_references(entry.schema.clone(), owner_ns, target_ns, target_def, target_def)?;
    if schema_reference_count > 0 {
      blockers.push(format!(
        "{owner_ns}/{owner_def} schema: `{target_ns}/{target_def}` is used as a type reference and cannot be converted to a value call"
      ));
    }

    if direct_macro_reference {
      continue;
    }

    let usages = runner::preprocess::trace_definition_source_usages(owner_ns, owner_def, &warnings, &CallStackList::default())
      .map_err(|failure| failure.msg)?;
    for usage in usages {
      if usage.target_ns.as_ref() != target_ns || usage.target_def.as_ref() != target_def {
        continue;
      }
      if owner_ns == target_ns && owner_def == target_def {
        blockers.push(format!(
          "{target_ns}/{target_def}: self-referential value initialization cannot be converted without changing its recursive evaluation model"
        ));
        continue;
      }
      if !usage.macro_origin.is_empty() {
        blockers.push(format!(
          "{owner_ns}/{owner_def}: target reference is produced across macro boundary {}",
          usage.macro_origin.join(" -> ")
        ));
        continue;
      }
      let Some(location) = usage.location else {
        blockers.push(format!(
          "{owner_ns}/{owner_def}: compiler resolved a target reference without a source coordinate"
        ));
        continue;
      };
      if location.ns.as_ref() != owner_ns || location.def.as_ref() != owner_def {
        blockers.push(format!(
          "{owner_ns}/{owner_def}: target reference points outside its editable source ({location})"
        ));
        continue;
      }
      let path = location.coord.iter().map(|value| usize::from(*value)).collect::<Vec<_>>();
      let original_node = navigate_to_path(&entry.code, &path)?;
      let Cirru::Leaf(original_leaf) = &original_node else {
        blockers.push(format!(
          "{owner_ns}/{owner_def}{}: resolved reference is not a source leaf",
          format_path(&path)
        ));
        continue;
      };
      let replacement_node = Cirru::List(vec![original_node.clone()]);
      let original_code = original_leaf.to_string();
      suggestions.push(FixSuggestion {
        rule_id: VALUE_TO_ZERO_ARG_FN_RULE,
        diagnostic_code: VALUE_TO_ZERO_ARG_FN_DIAGNOSTIC,
        semantic_layer: "surface",
        source_file: snapshot_file.to_owned(),
        definition: format!("{owner_ns}/{owner_def}"),
        path: format!("code{}", format_path(&path)),
        fingerprint: node_fingerprint(&original_node),
        origin_chain: vec![serde_json::json!({
          "kind": "resolved-value-read",
          "target": format!("{target_ns}/{target_def}"),
          "path": format_path(&path),
          "macro_origin": [],
        })],
        original: quoted_json(&original_node),
        replacement: Some(quoted_json(&replacement_node)),
        applicability: "machine-applicable",
        message: format!("Call the converted zero-argument function `{target_ns}/{target_def}`."),
        target_path: path,
        operation: Some(FixOperation::WrapLeafCall { original: original_code }),
      });
    }
  }
  if !blockers.is_empty() {
    blockers.sort();
    blockers.dedup();
    return Err(format!(
      "Semantic value-to-function refactor is not safe; no changes were written:\n{}",
      blockers.into_iter().map(|item| format!("- {item}")).collect::<Vec<_>>().join("\n")
    ));
  }

  let rewritten_schema = std::sync::Arc::new(CalcitTypeAnnotation::Fn(std::sync::Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: std::sync::Arc::new(vec![]),
    where_bounds: std::sync::Arc::new(vec![]),
    arg_types: vec![],
    return_type: target_entry.schema.clone(),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: std::sync::Arc::new(std::collections::HashSet::new()),
  })));
  let original_schema_node = schema_edn_to_source_node(&calcit_core::snapshot::schema_annotation_to_edn(target_entry.schema.as_ref()))?;
  let rewritten_schema_node = schema_edn_to_source_node(&calcit_core::snapshot::schema_annotation_to_edn(rewritten_schema.as_ref()))?;
  suggestions.push(FixSuggestion {
    rule_id: VALUE_TO_ZERO_ARG_FN_RULE,
    diagnostic_code: VALUE_TO_ZERO_ARG_FN_DIAGNOSTIC,
    semantic_layer: "surface",
    source_file: snapshot_file.to_owned(),
    definition: format!("{target_ns}/{target_def}"),
    path: "schema".to_owned(),
    fingerprint: node_fingerprint(&original_schema_node),
    origin_chain: vec![serde_json::json!({"kind": "derived-zero-arg-function-schema"})],
    original: quoted_json(&original_schema_node),
    replacement: Some(quoted_json(&rewritten_schema_node)),
    applicability: "machine-applicable",
    message: "Wrap the existing value schema as the return type of a zero-argument function.".to_owned(),
    target_path: vec![],
    operation: Some(FixOperation::ReplaceSchema {
      code: format_schema_operation(&rewritten_schema_node)?,
    }),
  });

  let rewritten_definition = Cirru::List(vec![
    Cirru::leaf("defn"),
    Cirru::leaf(target_def),
    Cirru::List(vec![]),
    target_items[2].clone(),
  ]);
  suggestions.push(FixSuggestion {
    rule_id: VALUE_TO_ZERO_ARG_FN_RULE,
    diagnostic_code: VALUE_TO_ZERO_ARG_FN_DIAGNOSTIC,
    semantic_layer: "surface",
    source_file: snapshot_file.to_owned(),
    definition: format!("{target_ns}/{target_def}"),
    path: "definition".to_owned(),
    fingerprint: node_fingerprint(&target_entry.code),
    origin_chain: vec![serde_json::json!({"kind": "definition", "target": format!("{target_ns}/{target_def}")})],
    original: quoted_json(&target_entry.code),
    replacement: Some(quoted_json(&rewritten_definition)),
    applicability: "machine-applicable",
    message: format!("Convert `{target_ns}/{target_def}` from `def` to a zero-argument `defn`."),
    target_path: vec![],
    operation: Some(FixOperation::ReplaceDefinition {
      code: format_quoted_nodes(std::slice::from_ref(&rewritten_definition))?,
    }),
  });
  Ok(suggestions)
}

pub(super) fn validate_zero_arg_value_refactor(
  snapshot: &Snapshot,
  project_definitions: &[(String, String)],
  target_ns: &str,
  target_def: &str,
) -> Result<(), String> {
  let warnings = RefCell::new(Vec::new());
  for (owner_ns, owner_def) in project_definitions {
    let entry = snapshot
      .files
      .get(owner_ns)
      .and_then(|file| file.defs.get(owner_def))
      .ok_or_else(|| format!("Project definition `{owner_ns}/{owner_def}` is missing from the staged snapshot."))?;
    if list_head(&entry.code) == Some("defmacro") && cirru_contains_target_reference(&entry.code, owner_ns, target_ns, target_def) {
      return Err(format!(
        "{owner_ns}/{owner_def}: staged macro source retains `{target_ns}/{target_def}`"
      ));
    }
    if quoted_region_contains_target_reference(&entry.code, owner_ns, target_ns, target_def) {
      return Err(format!(
        "{owner_ns}/{owner_def}: staged source retains quoted `{target_ns}/{target_def}` data"
      ));
    }
    let (_, schema_reference_count) =
      rewrite_loaded_schema_type_references(entry.schema.clone(), owner_ns, target_ns, target_def, target_def)?;
    if schema_reference_count > 0 {
      return Err(format!(
        "{owner_ns}/{owner_def} schema: staged source retains `{target_ns}/{target_def}` as a type reference"
      ));
    }
    for usage in runner::preprocess::trace_definition_source_usages(owner_ns, owner_def, &warnings, &CallStackList::default())
      .map_err(|failure| failure.msg)?
    {
      if usage.target_ns.as_ref() != target_ns || usage.target_def.as_ref() != target_def {
        continue;
      }
      if !usage.macro_origin.is_empty() {
        return Err(format!(
          "{owner_ns}/{owner_def}: staged target reference crosses macro boundary {}",
          usage.macro_origin.join(" -> ")
        ));
      }
      let location = usage
        .location
        .ok_or_else(|| format!("{owner_ns}/{owner_def}: staged target reference has no source coordinate"))?;
      let path = location.coord.iter().map(|value| usize::from(*value)).collect::<Vec<_>>();
      if !source_path_is_zero_arg_call(&entry.code, &path)? {
        return Err(format!(
          "{owner_ns}/{owner_def}{}: staged value reference is not a zero-argument call",
          format_path(&path)
        ));
      }
    }
    for (index, test) in entry.tests.iter().enumerate() {
      validate_attached_zero_arg_calls(
        &test.code,
        owner_ns,
        &format!("&calcit:validate-value-to-fn-test:{owner_def}:{index}"),
        &format!("{owner_ns}/{owner_def}#{}", test.name),
        target_ns,
        target_def,
      )?;
    }
    for (index, example) in entry.examples.iter().enumerate() {
      validate_attached_zero_arg_calls(
        example,
        owner_ns,
        &format!("&calcit:validate-value-to-fn-example:{owner_def}:{index}"),
        &format!("{owner_ns}/{owner_def} example {index}"),
        target_ns,
        target_def,
      )?;
    }
  }
  Ok(())
}

pub(super) fn validate_attached_zero_arg_calls(
  source: &Cirru,
  owner_ns: &str,
  synthetic_def: &str,
  source_label: &str,
  target_ns: &str,
  target_def: &str,
) -> Result<(), String> {
  if quoted_region_contains_target_reference(source, owner_ns, target_ns, target_def) {
    return Err(format!(
      "{source_label}: staged attached source retains quoted `{target_ns}/{target_def}` data"
    ));
  }
  if !cirru_contains_target_reference(source, owner_ns, target_ns, target_def) {
    return Ok(());
  }
  let wrapper = Cirru::List(vec![Cirru::leaf("fn"), Cirru::List(vec![]), source.clone()]);
  let parsed = code_to_calcit(&wrapper, owner_ns, synthetic_def, vec![])
    .map_err(|error| format!("{source_label}: failed to parse staged attached source: {error}"))?;
  let warnings = RefCell::new(Vec::new());
  for usage in runner::preprocess::trace_source_usages(&parsed, owner_ns, synthetic_def, &warnings, &CallStackList::default())
    .map_err(|failure| format!("{source_label}: failed to preprocess staged attached source: {}", failure.msg))?
  {
    if usage.target_ns.as_ref() != target_ns || usage.target_def.as_ref() != target_def {
      continue;
    }
    let macro_origin = usage
      .macro_origin
      .into_iter()
      .filter(|origin| origin != "calcit.core/fn")
      .collect::<Vec<_>>();
    if !macro_origin.is_empty() {
      return Err(format!(
        "{source_label}: staged target reference crosses macro boundary {}",
        macro_origin.join(" -> ")
      ));
    }
    let location = usage
      .location
      .ok_or_else(|| format!("{source_label}: staged target reference has no source coordinate"))?;
    let wrapper_path = location.coord.iter().map(|value| usize::from(*value)).collect::<Vec<_>>();
    let path = wrapper_path.strip_prefix(&[2]).ok_or_else(|| {
      format!(
        "{source_label}{}: staged coordinate is outside attached source",
        format_path(&wrapper_path)
      )
    })?;
    if !source_path_is_zero_arg_call(source, path)? {
      return Err(format!(
        "{source_label}{}: staged value reference is not a zero-argument call",
        format_path(path)
      ));
    }
  }
  Ok(())
}

pub(super) fn source_path_is_zero_arg_call(source: &Cirru, path: &[usize]) -> Result<bool, String> {
  let Some((&child_index, parent_path)) = path.split_last() else {
    return Ok(false);
  };
  let parent = navigate_to_path(source, parent_path)?;
  Ok(matches!(parent, Cirru::List(items) if child_index == 0 && items.len() == 1))
}

pub(super) fn validate_no_stale_attached_references(
  snapshot: &Snapshot,
  project_definitions: &[(String, String)],
  target_ns: &str,
  old_name: &str,
  new_name: &str,
) -> Result<(), String> {
  for (owner_ns, owner_def) in project_definitions {
    let entry = snapshot
      .files
      .get(owner_ns)
      .and_then(|file| file.defs.get(owner_def))
      .ok_or_else(|| format!("Project definition `{owner_ns}/{owner_def}` is missing from the staged snapshot."))?;
    for (index, test) in entry.tests.iter().enumerate() {
      if !cirru_contains_target_reference(&test.code, owner_ns, target_ns, old_name) {
        continue;
      }
      let source_label = format!("{owner_ns}/{owner_def}#{}", test.name);
      if plan_attached_source_rewrite(
        &test.code,
        owner_ns,
        &format!("&calcit:validate-rename-test:{owner_def}:{index}"),
        &source_label,
        target_ns,
        old_name,
        new_name,
      )?
      .is_some()
      {
        return Err(format!(
          "{source_label}: staged semantic rename left a resolved reference to `{target_ns}/{old_name}`"
        ));
      }
    }
    for (index, example) in entry.examples.iter().enumerate() {
      if !cirru_contains_target_reference(example, owner_ns, target_ns, old_name) {
        continue;
      }
      let source_label = format!("{owner_ns}/{owner_def} example {index}");
      if plan_attached_source_rewrite(
        example,
        owner_ns,
        &format!("&calcit:validate-rename-example:{owner_def}:{index}"),
        &source_label,
        target_ns,
        old_name,
        new_name,
      )?
      .is_some()
      {
        return Err(format!(
          "{source_label}: staged semantic rename left a resolved reference to `{target_ns}/{old_name}`"
        ));
      }
    }
    let (_, stale_count) = rewrite_loaded_schema_type_references(entry.schema.clone(), owner_ns, target_ns, old_name, new_name)?;
    if stale_count > 0 {
      return Err(format!(
        "{owner_ns}/{owner_def} schema: staged semantic rename left a type reference to `{target_ns}/{old_name}`"
      ));
    }
  }
  Ok(())
}

pub(super) fn source_name_resolves_to_target(owner_ns: &str, source: &str, target_ns: &str, target_def: &str) -> bool {
  if let Some((prefix, definition)) = source.rsplit_once('/') {
    if definition != target_def {
      return false;
    }
    if prefix == target_ns {
      return true;
    }
    return program::lookup_ns_target_in_import(owner_ns, prefix).is_some_and(|namespace| namespace.as_ref() == target_ns);
  }
  source == target_def
    && (owner_ns == target_ns
      || imported_definition_target(owner_ns, source)
        .is_some_and(|(namespace, definition)| namespace == target_ns && definition == target_def)
      // Core names are implicitly visible after local definitions and imports.
      // Lexical bindings are still checked by the compiler usage trace.
      || (target_ns == "calcit.core"
        && program::lookup_def_id(owner_ns, source).is_none()
        && imported_definition_target(owner_ns, source).is_none()
        && program::lookup_def_id("calcit.core", source).is_some()))
}

pub(super) fn cirru_contains_target_reference(node: &Cirru, owner_ns: &str, target_ns: &str, target_def: &str) -> bool {
  match node {
    Cirru::Leaf(value) => source_name_resolves_to_target(owner_ns, value, target_ns, target_def),
    Cirru::List(items) => items
      .iter()
      .any(|item| cirru_contains_target_reference(item, owner_ns, target_ns, target_def)),
  }
}

pub(super) fn quoted_region_contains_target_reference(node: &Cirru, owner_ns: &str, target_ns: &str, target_def: &str) -> bool {
  let Cirru::List(items) = node else { return false };
  if items
    .first()
    .is_some_and(|head| head.eq_leaf("quote") || head.eq_leaf("quasiquote"))
  {
    return items
      .iter()
      .skip(1)
      .any(|item| cirru_contains_target_reference(item, owner_ns, target_ns, target_def));
  }
  items
    .iter()
    .any(|item| quoted_region_contains_target_reference(item, owner_ns, target_ns, target_def))
}

pub(super) struct AttachedSourceRewrite {
  pub(super) code: Cirru,
  pub(super) origin_chain: Vec<Value>,
}

pub(super) struct AttachedRewriteTarget<'a> {
  pub(super) namespace: &'a str,
  pub(super) definition: &'a str,
  pub(super) allow_preserving_macros: bool,
}

/// Resolve references inside one definition-attached executable source without guessing from leaf text.
pub(super) fn plan_attached_source_rewrite(
  source: &Cirru,
  owner_ns: &str,
  synthetic_def: &str,
  source_label: &str,
  target_ns: &str,
  old_name: &str,
  new_name: &str,
) -> Result<Option<AttachedSourceRewrite>, String> {
  plan_attached_source_rewrite_with(
    source,
    owner_ns,
    synthetic_def,
    source_label,
    AttachedRewriteTarget {
      namespace: target_ns,
      definition: old_name,
      allow_preserving_macros: false,
    },
    &|source_leaf, _| semantic_rename_leaf_replacement(source_leaf, old_name, target_ns, new_name).map(Cirru::leaf),
  )
}

pub(super) fn plan_attached_value_call_rewrite(
  source: &Cirru,
  owner_ns: &str,
  synthetic_def: &str,
  source_label: &str,
  target_ns: &str,
  target_def: &str,
) -> Result<Option<AttachedSourceRewrite>, String> {
  plan_attached_source_rewrite_with(
    source,
    owner_ns,
    synthetic_def,
    source_label,
    AttachedRewriteTarget {
      namespace: target_ns,
      definition: target_def,
      allow_preserving_macros: false,
    },
    &|source_leaf, _| Ok(Cirru::List(vec![Cirru::leaf(source_leaf)])),
  )
}

pub(super) fn plan_attached_source_rewrite_with<F>(
  source: &Cirru,
  owner_ns: &str,
  synthetic_def: &str,
  source_label: &str,
  target: AttachedRewriteTarget<'_>,
  rewrite_leaf: &F,
) -> Result<Option<AttachedSourceRewrite>, String>
where
  F: Fn(&str, &[usize]) -> Result<Cirru, String>,
{
  let AttachedRewriteTarget {
    namespace: target_ns,
    definition: target_def,
    allow_preserving_macros,
  } = target;
  if quoted_region_contains_target_reference(source, owner_ns, target_ns, target_def) {
    return Err(format!(
      "{source_label}: quoted source contains `{target_ns}/{target_def}` and may be consumed dynamically"
    ));
  }
  let wrapper = Cirru::List(vec![Cirru::leaf("fn"), Cirru::List(vec![]), source.clone()]);
  let parsed = code_to_calcit(&wrapper, owner_ns, synthetic_def, vec![])
    .map_err(|error| format!("{source_label}: failed to parse attached source for semantic refactor: {error}"))?;
  let warnings = RefCell::new(Vec::new());
  let usages = runner::preprocess::trace_source_usages(&parsed, owner_ns, synthetic_def, &warnings, &CallStackList::default())
    .map_err(|failure| {
      format!(
        "{source_label}: failed to preprocess attached source for semantic refactor: {}",
        failure.msg
      )
    })?;
  let mut rewrites = BTreeMap::<Vec<usize>, (String, Cirru, Vec<String>)>::new();
  for usage in usages {
    if usage.target_ns.as_ref() != target_ns || usage.target_def.as_ref() != target_def {
      continue;
    }
    let macro_origin = usage
      .macro_origin
      .into_iter()
      .filter(|origin| origin != "calcit.core/fn")
      .collect::<Vec<_>>();
    if !macro_origin.is_empty()
      && !(allow_preserving_macros
        && macro_origin
          .iter()
          .all(|origin| preserves_nominal_method_call_through_macro(origin)))
    {
      return Err(format!(
        "{source_label}: target reference is produced across macro boundary {}",
        macro_origin.join(" -> ")
      ));
    }
    let Some(location) = usage.location else {
      return Err(format!(
        "{source_label}: compiler resolved a target reference without a source coordinate"
      ));
    };
    if location.ns.as_ref() != owner_ns || location.def.as_ref() != synthetic_def {
      return Err(format!(
        "{source_label}: target reference points outside its editable attached source ({location})"
      ));
    }
    let wrapper_path = location.coord.iter().map(|value| usize::from(*value)).collect::<Vec<_>>();
    let Some(path) = wrapper_path.strip_prefix(&[2]) else {
      return Err(format!(
        "{source_label}{}: compiler coordinate does not point into the attached expression",
        format_path(&wrapper_path)
      ));
    };
    let node = navigate_to_path(source, path)?;
    let Cirru::Leaf(source_leaf) = node else {
      return Err(format!(
        "{source_label}{}: resolved reference is not a source leaf",
        format_path(path)
      ));
    };
    let replacement = rewrite_leaf(&source_leaf, path).map_err(|error| format!("{source_label}{}: {error}", format_path(path)))?;
    rewrites.insert(path.to_vec(), (source_leaf.to_string(), replacement, macro_origin));
  }
  if rewrites.is_empty() {
    return Ok(None);
  }

  let mut rewritten = source.clone();
  let mut origin_chain = Vec::with_capacity(rewrites.len());
  for (path, (original, replacement, macro_origin)) in rewrites {
    replace_attached_source_node(&mut rewritten, &path, &original, &replacement)?;
    origin_chain.push(serde_json::json!({
      "kind": "resolved-attached-source",
      "target": format!("{target_ns}/{target_def}"),
      "path": format_path(&path),
      "macro_origin": macro_origin,
    }));
  }
  Ok(Some(AttachedSourceRewrite {
    code: rewritten,
    origin_chain,
  }))
}

pub(super) fn semantic_rename_leaf_replacement(
  source_leaf: &str,
  old_name: &str,
  target_ns: &str,
  new_name: &str,
) -> Result<String, String> {
  if let Some((prefix, source_name)) = source_leaf.rsplit_once('/') {
    if source_name != old_name {
      return Err(format!("resolved leaf `{source_leaf}` does not name `{old_name}`"));
    }
    Ok(format!("{prefix}/{new_name}"))
  } else if source_leaf == old_name {
    Ok(format!("{target_ns}/{new_name}"))
  } else {
    Err(format!("resolved leaf `{source_leaf}` does not name `{old_name}`"))
  }
}

pub(super) fn replace_attached_source_node(
  node: &mut Cirru,
  path: &[usize],
  expected: &str,
  replacement: &Cirru,
) -> Result<(), String> {
  replace_attached_source_tree(node, path, &Cirru::leaf(expected), replacement)
}

/// Replace a checked source subtree without interpreting its payload as executable code.
pub(super) fn replace_attached_source_tree(
  node: &mut Cirru,
  path: &[usize],
  expected: &Cirru,
  replacement: &Cirru,
) -> Result<(), String> {
  if path.is_empty() {
    if node != expected {
      return Err(format!(
        "Attached source changed while planning rewrite: expected `{expected}`, got `{node}`"
      ));
    }
    *node = replacement.clone();
    return Ok(());
  }
  let Cirru::List(items) = node else {
    return Err(format!("Attached source path {} traverses a leaf", format_path(path)));
  };
  let index = path[0];
  let child = items
    .get_mut(index)
    .ok_or_else(|| format!("Attached source path {} is out of range", format_path(path)))?;
  replace_attached_source_tree(child, &path[1..], expected, replacement)
}

pub(super) fn rewrite_loaded_schema_type_references(
  schema: std::sync::Arc<CalcitTypeAnnotation>,
  owner_ns: &str,
  target_ns: &str,
  old_name: &str,
  new_name: &str,
) -> Result<(std::sync::Arc<CalcitTypeAnnotation>, usize), String> {
  let replacements = Cell::new(0);
  let rewritten = runner::preprocess::map_schema_references(
    schema,
    &|name, args| {
      if source_name_resolves_to_target(owner_ns, name, target_ns, old_name) {
        let replacement = semantic_rename_leaf_replacement(name, old_name, target_ns, new_name)
          .expect("a compiler-loaded matching TypeRef must preserve the selected definition name");
        replacements.set(replacements.get() + 1);
        std::sync::Arc::new(CalcitTypeAnnotation::TypeRef(replacement.into(), args))
      } else {
        std::sync::Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), args))
      }
    },
    &|trait_def| {
      let source_name = trait_def.definition_ref.as_deref().unwrap_or_else(|| trait_def.name.ref_str());
      if !source_name_resolves_to_target(owner_ns, source_name, target_ns, old_name) {
        return trait_def;
      }
      let replacement = semantic_rename_leaf_replacement(source_name, old_name, target_ns, new_name)
        .expect("a compiler-loaded matching trait bound must preserve the selected definition name");
      let mut rewritten = trait_def.as_ref().clone();
      rewritten.name = cirru_edn::EdnTag::new(new_name);
      if rewritten.definition_ref.is_some() {
        rewritten.definition_ref = Some(replacement.trim_start_matches('\'').into());
      }
      replacements.set(replacements.get() + 1);
      std::sync::Arc::new(rewritten)
    },
  );
  Ok((rewritten, replacements.get()))
}

pub(super) fn plan_referred_import_removals(
  snapshot: &Snapshot,
  snapshot_file: &str,
  target_ns: &str,
  old_name: &str,
  new_name: &str,
) -> Result<Vec<FixSuggestion>, String> {
  let mut suggestions = Vec::new();
  let mut namespaces = snapshot.files.keys().cloned().collect::<Vec<_>>();
  namespaces.sort();
  for namespace in namespaces {
    if namespace != snapshot.package && !namespace.starts_with(&format!("{}.", snapshot.package)) {
      continue;
    }
    let file = &snapshot.files[&namespace];
    let Cirru::List(ns_items) = &file.ns.code else { continue };
    let Some(Cirru::List(require_items)) = ns_items.get(2) else {
      continue;
    };
    if !require_items.first().is_some_and(|head| head.eq_leaf(":require")) {
      continue;
    }
    let original_rule_nodes = require_items.iter().skip(1).cloned().collect::<Vec<_>>();
    let mut rules = Vec::with_capacity(original_rule_nodes.len());
    let mut changed = false;
    for rule in &original_rule_nodes {
      let Cirru::List(items) = rule else {
        rules.push(rule.clone());
        continue;
      };
      if items.len() != 3 || !items[0].eq_leaf(target_ns) || !items[1].eq_leaf(":refer") {
        rules.push(rule.clone());
        continue;
      }
      let Cirru::List(referred) = &items[2] else {
        rules.push(rule.clone());
        continue;
      };
      let next_referred = referred.iter().filter(|item| !item.eq_leaf(old_name)).cloned().collect::<Vec<_>>();
      if next_referred.len() != referred.len() {
        changed = true;
        if next_referred.iter().any(|item| !item.eq_leaf("[]")) {
          let mut next_items = items.clone();
          next_items[2] = Cirru::List(next_referred);
          rules.push(Cirru::List(next_items));
        }
      } else {
        rules.push(rule.clone());
      }
    }
    if !changed {
      continue;
    }
    let original_rules = Cirru::List(original_rule_nodes);
    let replacement_rules = Cirru::List(rules.clone());
    let rules_json = Value::Array(rules.iter().map(cirru_to_json_value).collect());
    suggestions.push(FixSuggestion {
      rule_id: RENAME_DEFINITION_RULE,
      diagnostic_code: RENAME_DEFINITION_DIAGNOSTIC,
      semantic_layer: "surface",
      source_file: snapshot_file.to_owned(),
      definition: namespace.clone(),
      path: "ns.:require".to_owned(),
      fingerprint: node_fingerprint(&original_rules),
      origin_chain: vec![serde_json::json!({"kind": "refer-import", "target": format!("{target_ns}/{old_name}")})],
      original: quoted_json(&original_rules),
      replacement: Some(quoted_json(&replacement_rules)),
      applicability: "machine-applicable",
      message: format!(
        "Remove the stale `:refer` binding for `{target_ns}/{old_name}`; rewritten usages name `{target_ns}/{new_name}` explicitly."
      ),
      target_path: vec![],
      operation: Some(FixOperation::ReplaceImports {
        code: serde_json::to_string(&rules_json).map_err(|error| format!("Failed to encode import rewrite: {error}"))?,
      }),
    });
  }
  Ok(suggestions)
}
