//! CLI option validation, rule metadata, operation lowering, VCS guard, and report rendering.

use super::*;

pub(super) fn emit_fix_report(report: &FixReport<'_>, format: &str) -> Result<(), String> {
  match StructuredOutputFormat::parse(format, "fix")? {
    StructuredOutputFormat::Json => println!(
      "{}",
      serde_json::to_string(report).map_err(|error| format!("Failed to serialize fix result: {error}"))?
    ),
    StructuredOutputFormat::Edn => {
      let value = serde_json::to_value(report).map_err(|error| format!("Failed to encode fix result: {error}"))?;
      println!("{}", format_json_value_as_edn(&value)?);
    }
    StructuredOutputFormat::Human => print_human_report(report),
  }
  Ok(())
}

/// Recreate the exact selection arguments for staged post-fix validation.
pub(super) fn fix_scope_args(options: &FixCommand) -> Vec<String> {
  let mut args = Vec::new();
  if options.include_attached {
    args.push("--include-attached".to_owned());
  }
  if let Some(namespace) = &options.ns {
    args.push("--ns".to_owned());
    args.push(namespace.clone());
  }
  if let Some(definition) = &options.definition {
    args.push("--def".to_owned());
    args.push(definition.clone());
  }
  if let Some(rule) = &options.rule {
    args.push("--rule".to_owned());
    args.push(rule.clone());
  }
  if let Some(preset) = &options.preset {
    args.push("--preset".to_owned());
    args.push(preset.clone());
  }
  if let Some(workflow) = &options.workflow {
    args.push("--workflow".to_owned());
    args.push(workflow.clone());
  }
  if let Some(replacement) = &options.replacement_name {
    args.push("--to".to_owned());
    args.push(replacement.clone());
  }
  if let Some(at) = &options.at {
    args.push("--at".to_owned());
    args.push(at.clone());
  }
  args
}

/// Reject ambiguous modes, incomplete scopes, and unknown stable rule IDs.
pub(super) fn validate_options(options: &FixCommand) -> Result<(), String> {
  StructuredOutputFormat::parse(&options.format, "fix")?;
  // Rule names answer first so flags such as `--include-attached` cannot hide unknown or retired-rule guidance.
  if options.rule.as_deref() == Some(OPTIONAL_PARAMETERS_RULE) {
    return Err(format!(
      "Fix rule `{OPTIONAL_PARAMETERS_RULE}` was retired in 0.48.0 together with legacy `?` optional parameters. Run it with a 0.47.x Calcit CLI before upgrading, or migrate `?` parameters to trailing `Option<T>` omission; see docs/run/upgrade.md."
    ));
  }
  if let Some(rule) = options.rule.as_deref()
    && !matches!(
      rule,
      REMOVED_DATA_API_RULE
        | REDUNDANT_DO_RULE
        | SINGLE_EXPRESSION_DO_RULE
        | NAMED_ENUM_CONSTRUCTOR_RULE
        | NAMED_STRUCT_CONSTRUCTOR_RULE
        | CORE_OPTION_METHOD_RULE
        | CORE_RESULT_METHOD_RULE
        | CORE_IDENTITY_CONVERSION_RULE
        | RENAME_DEFINITION_RULE
        | RENAME_LOCAL_RULE
        | VALUE_TO_ZERO_ARG_FN_RULE
        | SYNTHESIZE_SCHEMA_RULE
        | SPREAD_CALL_PROOF_RULE
        | UNSAFE_COERCE_BOUNDARY_RULE
        | ASSERT_TYPE_PROOF_RULE
        | CONCRETE_RETURN_PROOF_RULE
        | CALLABLE_CONTRACT_PROOF_RULE
        | NOMINAL_WRITE_PROOF_RULE
        | CORE_ABSENCE_RULE
        | LEGACY_COMMENT_NIL_RULE
        | REDUNDANT_HINT_FN_RULE
        | JS_FFI_NAMESPACE_RULE
        | EFFECT_FEATURES_RULE
    )
  {
    return Err(
      format!(
        "Unknown fix rule `{rule}`. Available rules: `{REMOVED_DATA_API_RULE}`, `{REDUNDANT_DO_RULE}`, `{SINGLE_EXPRESSION_DO_RULE}`, `{NAMED_ENUM_CONSTRUCTOR_RULE}`, `{NAMED_STRUCT_CONSTRUCTOR_RULE}`, `{CORE_OPTION_METHOD_RULE}`, `{CORE_RESULT_METHOD_RULE}`, `{CORE_IDENTITY_CONVERSION_RULE}`, `{RENAME_DEFINITION_RULE}`, `{RENAME_LOCAL_RULE}`, `{VALUE_TO_ZERO_ARG_FN_RULE}`, `{SYNTHESIZE_SCHEMA_RULE}`, `{SPREAD_CALL_PROOF_RULE}`, `{CORE_ABSENCE_RULE}`, `{LEGACY_COMMENT_NIL_RULE}`, `{REDUNDANT_HINT_FN_RULE}`, `{JS_FFI_NAMESPACE_RULE}`, `{EFFECT_FEATURES_RULE}`. Rules retired in earlier releases are listed with their last shipping CLI in docs/run/upgrade.md and docs/run/upgrade-history.md."
      ) + &format!(
        " Review-only compiler rules: `{UNSAFE_COERCE_BOUNDARY_RULE}`, `{ASSERT_TYPE_PROOF_RULE}`, `{CONCRETE_RETURN_PROOF_RULE}`, `{CALLABLE_CONTRACT_PROOF_RULE}`, `{NOMINAL_WRITE_PROOF_RULE}`."
      ),
    );
  }
  if options.include_attached {
    let selected = selected_rule_ids(options);
    let unsupported = selected
      .iter()
      .copied()
      .filter(|rule| !supports_attached_migrations(rule))
      .collect::<Vec<_>>();
    if selected.is_empty() || !unsupported.is_empty() {
      return Err(format!(
        "`--include-attached` requires a fully supported explicit rule or preset; attached coverage is not implemented for: {}.",
        if unsupported.is_empty() {
          "the selected rule".to_owned()
        } else {
          unsupported.join(", ")
        }
      ));
    }
  }
  if let Some(workflow) = options.workflow.as_deref()
    && workflow != "strict"
  {
    return Err(format!("Unknown fix workflow `{workflow}`. Available workflows: `strict`."));
  }
  if options.workflow.is_none() && options.verify {
    return Err("`calcit fix --verify` requires `--workflow strict`.".to_owned());
  }
  if options.workflow.is_some() && options.apply && options.expect_revision.is_none() {
    return Err("`calcit fix --workflow strict --apply` requires `--expect-revision` from a reviewed workflow plan.".to_owned());
  }
  if options.workflow.is_some()
    && (options.ns.is_some()
      || options.definition.is_some()
      || options.rule.is_some()
      || options.preset.is_some()
      || options.replacement_name.is_some())
  {
    return Err(
      "`calcit fix --workflow strict` is project-scoped and conflicts with --ns, --def, --rule, --preset, and --to.".to_owned(),
    );
  }
  if options.verify && (options.apply || options.dry_run || options.allow_dirty || options.allow_no_vcs) {
    return Err(
      "`calcit fix --workflow strict --verify` is read-only and conflicts with --apply, --dry-run, --allow-dirty, and --allow-no-vcs."
        .to_owned(),
    );
  }
  if options.apply && options.dry_run {
    return Err("`calcit fix --apply` conflicts with `--dry-run`; omit both flags to preview.".to_owned());
  }
  if options.definition.is_some() && options.ns.is_none() {
    return Err("`calcit fix --def` requires an exact `--ns` scope.".to_owned());
  }
  if options.rule.is_some() && options.preset.is_some() {
    return Err("`calcit fix --rule` conflicts with `--preset`; choose one explicit migration selection.".to_owned());
  }
  let semantic_rename = options.rule.as_deref() == Some(RENAME_DEFINITION_RULE);
  let local_rename = options.rule.as_deref() == Some(RENAME_LOCAL_RULE);
  if local_rename {
    if options.ns.is_none() || options.definition.is_none() || options.at.is_none() || options.replacement_name.is_none() {
      return Err(format!(
        "Fix rule `{RENAME_LOCAL_RULE}` requires exact `--ns`, `--def`, `--at <binding path>`, and `--to` arguments."
      ));
    }
    super::super::common::parse_path(options.at.as_deref().expect("checked --at"))?;
  } else if options.at.is_some() {
    return Err(format!("`calcit fix --at` is only valid with `--rule {RENAME_LOCAL_RULE}`."));
  }
  let value_to_zero_arg_fn = options.rule.as_deref() == Some(VALUE_TO_ZERO_ARG_FN_RULE);
  let schema_synthesis = options.rule.as_deref() == Some(SYNTHESIZE_SCHEMA_RULE);
  if semantic_rename {
    if options.ns.is_none() || options.definition.is_none() || options.replacement_name.is_none() {
      return Err(format!(
        "Fix rule `{RENAME_DEFINITION_RULE}` requires exact `--ns`, `--def`, and `--to` arguments."
      ));
    }
    let replacement = options.replacement_name.as_deref().expect("checked replacement name");
    if replacement.is_empty() || replacement.contains('/') {
      return Err("`calcit fix --to` must be one non-empty unqualified definition name.".to_owned());
    }
  } else if value_to_zero_arg_fn || schema_synthesis {
    if options.ns.is_none() || options.definition.is_none() {
      return Err(format!(
        "Fix rule `{}` requires exact `--ns` and `--def` arguments.",
        options.rule.as_deref().expect("checked exact schema/refactor rule")
      ));
    }
    if options.replacement_name.is_some() {
      return Err(format!(
        "Fix rule `{}` does not accept `--to`.",
        options.rule.as_deref().expect("checked exact schema/refactor rule")
      ));
    }
  } else if options.replacement_name.is_some() && !local_rename {
    return Err(format!(
      "`calcit fix --to` is only valid with `--rule {RENAME_DEFINITION_RULE}` or `--rule {RENAME_LOCAL_RULE}`."
    ));
  }
  if let Some(preset) = options.preset.as_deref()
    && !matches!(
      preset,
      SURFACE_LATEST_V1_PRESET | SURFACE_LATEST_V2_PRESET | CORE_API_028_V1_PRESET | CORE_API_029_V1_PRESET
    )
  {
    return Err(format!(
      "Unknown fix preset `{preset}`. Available presets: `{SURFACE_LATEST_V1_PRESET}`, `{SURFACE_LATEST_V2_PRESET}`, `{CORE_API_028_V1_PRESET}`, `{CORE_API_029_V1_PRESET}`."
    ));
  }
  Ok(())
}

/// Expand one explicit rule or versioned preset into a deterministic rule sequence.
pub(super) fn selected_rule_ids(options: &FixCommand) -> Vec<&'static str> {
  if options.workflow.as_deref() == Some("strict") {
    return SURFACE_LATEST_V2_RULES
      .iter()
      .copied()
      .chain([
        SPREAD_CALL_PROOF_RULE,
        UNSAFE_COERCE_BOUNDARY_RULE,
        ASSERT_TYPE_PROOF_RULE,
        CONCRETE_RETURN_PROOF_RULE,
        CALLABLE_CONTRACT_PROOF_RULE,
        NOMINAL_WRITE_PROOF_RULE,
      ])
      .collect();
  }
  if let Some(rule) = options.rule.as_deref() {
    if matches!(
      rule,
      RENAME_DEFINITION_RULE
        | RENAME_LOCAL_RULE
        | VALUE_TO_ZERO_ARG_FN_RULE
        | SYNTHESIZE_SCHEMA_RULE
        | SPREAD_CALL_PROOF_RULE
        | UNSAFE_COERCE_BOUNDARY_RULE
        | ASSERT_TYPE_PROOF_RULE
        | CONCRETE_RETURN_PROOF_RULE
        | CALLABLE_CONTRACT_PROOF_RULE
        | NOMINAL_WRITE_PROOF_RULE
        | CORE_OPTION_METHOD_RULE
        | CORE_RESULT_METHOD_RULE
        | CORE_IDENTITY_CONVERSION_RULE
        | CORE_ABSENCE_RULE
        | LEGACY_COMMENT_NIL_RULE
        | REDUNDANT_HINT_FN_RULE
        | JS_FFI_NAMESPACE_RULE
        | EFFECT_FEATURES_RULE
    ) {
      return vec![match rule {
        RENAME_DEFINITION_RULE => RENAME_DEFINITION_RULE,
        RENAME_LOCAL_RULE => RENAME_LOCAL_RULE,
        VALUE_TO_ZERO_ARG_FN_RULE => VALUE_TO_ZERO_ARG_FN_RULE,
        SYNTHESIZE_SCHEMA_RULE => SYNTHESIZE_SCHEMA_RULE,
        SPREAD_CALL_PROOF_RULE => SPREAD_CALL_PROOF_RULE,
        UNSAFE_COERCE_BOUNDARY_RULE => UNSAFE_COERCE_BOUNDARY_RULE,
        ASSERT_TYPE_PROOF_RULE => ASSERT_TYPE_PROOF_RULE,
        CONCRETE_RETURN_PROOF_RULE => CONCRETE_RETURN_PROOF_RULE,
        CALLABLE_CONTRACT_PROOF_RULE => CALLABLE_CONTRACT_PROOF_RULE,
        NOMINAL_WRITE_PROOF_RULE => NOMINAL_WRITE_PROOF_RULE,
        CORE_OPTION_METHOD_RULE => CORE_OPTION_METHOD_RULE,
        CORE_RESULT_METHOD_RULE => CORE_RESULT_METHOD_RULE,
        CORE_IDENTITY_CONVERSION_RULE => CORE_IDENTITY_CONVERSION_RULE,
        CORE_ABSENCE_RULE => CORE_ABSENCE_RULE,
        LEGACY_COMMENT_NIL_RULE => LEGACY_COMMENT_NIL_RULE,
        REDUNDANT_HINT_FN_RULE => REDUNDANT_HINT_FN_RULE,
        JS_FFI_NAMESPACE_RULE => JS_FFI_NAMESPACE_RULE,
        _ => EFFECT_FEATURES_RULE,
      }];
    }
    return AVAILABLE_RULES.iter().copied().filter(|candidate| *candidate == rule).collect();
  }
  match options.preset.as_deref() {
    Some(SURFACE_LATEST_V1_PRESET) => SURFACE_LATEST_V1_RULES.to_vec(),
    Some(SURFACE_LATEST_V2_PRESET) => SURFACE_LATEST_V2_RULES.to_vec(),
    Some(CORE_API_028_V1_PRESET) => CORE_API_028_V1_RULES.to_vec(),
    Some(CORE_API_029_V1_PRESET) => CORE_API_029_V1_RULES.to_vec(),
    _ => AVAILABLE_RULES.to_vec(),
  }
}

/// Describe how a current normalization rule is derived without coupling it to a source release.
pub(super) fn fix_rule_metadata(rule_id: &'static str) -> FixRuleMetadata {
  match rule_id {
    CORE_ABSENCE_RULE => FixRuleMetadata {
      rule_id,
      diagnostic_code: CORE_ABSENCE_DIAGNOSTIC,
      evidence_source: "legacy-nil-consumer-and-proven-receiver-domain",
      lifecycle: "migration-bridge",
      source_version_required: false,
    },
    LEGACY_COMMENT_NIL_RULE => FixRuleMetadata {
      rule_id,
      diagnostic_code: LEGACY_COMMENT_NIL_DIAGNOSTIC,
      evidence_source: "resolved-source-ast-and-schema",
      lifecycle: "migration-bridge",
      source_version_required: false,
    },
    CALLABLE_CONTRACT_PROOF_RULE | NOMINAL_WRITE_PROOF_RULE => FixRuleMetadata {
      rule_id,
      diagnostic_code: "E_CALL_ARGUMENT_UNPROVEN",
      evidence_source: "current-diagnostic",
      lifecycle: "current-semantics",
      source_version_required: false,
    },
    CONCRETE_RETURN_PROOF_RULE => FixRuleMetadata {
      rule_id,
      diagnostic_code: CONCRETE_RETURN_PROOF_DIAGNOSTIC,
      evidence_source: "current-diagnostic",
      lifecycle: "current-semantics",
      source_version_required: false,
    },
    ASSERT_TYPE_PROOF_RULE => FixRuleMetadata {
      rule_id,
      diagnostic_code: ASSERT_TYPE_PROOF_DIAGNOSTIC,
      evidence_source: "current-diagnostic",
      lifecycle: "current-semantics",
      source_version_required: false,
    },
    UNSAFE_COERCE_BOUNDARY_RULE => FixRuleMetadata {
      rule_id,
      diagnostic_code: UNSAFE_COERCE_BOUNDARY_DIAGNOSTIC,
      evidence_source: "current-diagnostic",
      lifecycle: "current-semantics",
      source_version_required: false,
    },
    REMOVED_DATA_API_RULE => FixRuleMetadata {
      rule_id,
      diagnostic_code: REMOVED_DATA_API_DIAGNOSTIC,
      evidence_source: "current-diagnostic",
      lifecycle: "current-semantics",
      source_version_required: false,
    },
    EFFECT_FEATURES_RULE => FixRuleMetadata {
      rule_id,
      diagnostic_code: EFFECT_FEATURES_DIAGNOSTIC,
      evidence_source: "compiled-effect-summary",
      lifecycle: "current-semantics",
      source_version_required: false,
    },
    REDUNDANT_HINT_FN_RULE => FixRuleMetadata {
      rule_id,
      diagnostic_code: REDUNDANT_HINT_FN_DIAGNOSTIC,
      evidence_source: "compiled-type-inference",
      lifecycle: "current-semantics",
      source_version_required: false,
    },
    REDUNDANT_DO_RULE => FixRuleMetadata {
      rule_id,
      diagnostic_code: REDUNDANT_DO_DIAGNOSTIC,
      evidence_source: "resolved-source-ast",
      lifecycle: "current-semantics",
      source_version_required: false,
    },
    SINGLE_EXPRESSION_DO_RULE => FixRuleMetadata {
      rule_id,
      diagnostic_code: SINGLE_EXPRESSION_DO_DIAGNOSTIC,
      evidence_source: "resolved-source-ast",
      lifecycle: "current-semantics",
      source_version_required: false,
    },
    NAMED_ENUM_CONSTRUCTOR_RULE => FixRuleMetadata {
      rule_id,
      diagnostic_code: NAMED_ENUM_CONSTRUCTOR_DIAGNOSTIC,
      evidence_source: "resolved-source-ast",
      lifecycle: "current-semantics",
      source_version_required: false,
    },
    NAMED_STRUCT_CONSTRUCTOR_RULE => FixRuleMetadata {
      rule_id,
      diagnostic_code: NAMED_STRUCT_CONSTRUCTOR_DIAGNOSTIC,
      evidence_source: "resolved-source-ast",
      lifecycle: "current-semantics",
      source_version_required: false,
    },
    CORE_OPTION_METHOD_RULE => FixRuleMetadata {
      rule_id,
      diagnostic_code: CORE_OPTION_METHOD_DIAGNOSTIC,
      evidence_source: "compiler-resolved-reference-and-proven-receiver-method",
      lifecycle: "semantic-refactor",
      source_version_required: false,
    },
    CORE_RESULT_METHOD_RULE => FixRuleMetadata {
      rule_id,
      diagnostic_code: CORE_RESULT_METHOD_DIAGNOSTIC,
      evidence_source: "compiler-resolved-reference-and-proven-receiver-method",
      lifecycle: "semantic-refactor",
      source_version_required: false,
    },
    CORE_IDENTITY_CONVERSION_RULE => FixRuleMetadata {
      rule_id,
      diagnostic_code: CORE_IDENTITY_CONVERSION_DIAGNOSTIC,
      evidence_source: "reader-resolved-builtin-proc-and-proven-conversion-argument",
      lifecycle: "semantic-refactor",
      source_version_required: false,
    },
    JS_FFI_NAMESPACE_RULE => FixRuleMetadata {
      rule_id,
      diagnostic_code: JS_FFI_NAMESPACE_DIAGNOSTIC,
      evidence_source: "lexical-scope-and-js-ffi-builtin-table",
      lifecycle: "migration-bridge",
      source_version_required: false,
    },
    RENAME_DEFINITION_RULE => FixRuleMetadata {
      rule_id,
      diagnostic_code: RENAME_DEFINITION_DIAGNOSTIC,
      evidence_source: "compiler-resolved-reference",
      lifecycle: "semantic-refactor",
      source_version_required: false,
    },
    RENAME_LOCAL_RULE => FixRuleMetadata {
      rule_id,
      diagnostic_code: RENAME_LOCAL_DIAGNOSTIC,
      evidence_source: "core-binding-scope-and-preprocessed-locals",
      lifecycle: "semantic-refactor",
      source_version_required: false,
    },
    VALUE_TO_ZERO_ARG_FN_RULE => FixRuleMetadata {
      rule_id,
      diagnostic_code: VALUE_TO_ZERO_ARG_FN_DIAGNOSTIC,
      evidence_source: "compiler-resolved-reference",
      lifecycle: "semantic-refactor",
      source_version_required: false,
    },
    SYNTHESIZE_SCHEMA_RULE => FixRuleMetadata {
      rule_id,
      diagnostic_code: SYNTHESIZE_SCHEMA_DIAGNOSTIC,
      evidence_source: "compiled-type-inference",
      lifecycle: "semantic-refactor",
      source_version_required: false,
    },
    SPREAD_CALL_PROOF_RULE => FixRuleMetadata {
      rule_id,
      diagnostic_code: SPREAD_CALL_PROOF_DIAGNOSTIC,
      evidence_source: "compiler-fixed-call-proof",
      lifecycle: "semantic-refactor",
      source_version_required: false,
    },
    _ => unreachable!("selected fix rule must have current-semantics metadata"),
  }
}

/// Lower one typed suggestion into guarded tree commands for the staged transaction.
pub(super) fn suggestion_operations(suggestion: &FixSuggestion) -> Vec<Vec<String>> {
  match &suggestion.operation {
    Some(FixOperation::ReplaceLeaf { original, replacement }) => vec![vec![
      "tree".to_owned(),
      "replace".to_owned(),
      suggestion.definition.clone(),
      "--path".to_owned(),
      format_path(&suggestion.target_path),
      "--expect".to_owned(),
      format!("quote {original}"),
      "--code".to_owned(),
      format!("quote {replacement}"),
    ]],
    Some(FixOperation::WrapLeafCall { original }) => vec![vec![
      "tree".to_owned(),
      "replace".to_owned(),
      suggestion.definition.clone(),
      "--path".to_owned(),
      format_path(&suggestion.target_path),
      "--expect".to_owned(),
      format!("quote {original}"),
      "--code".to_owned(),
      format!("quote $ {original}"),
    ]],
    Some(FixOperation::ReplaceNode { original, replacement }) => vec![vec![
      "tree".to_owned(),
      "replace".to_owned(),
      suggestion.definition.clone(),
      "--path".to_owned(),
      format_path(&suggestion.target_path),
      "--expect".to_owned(),
      format!("quote $ {original}"),
      "--code".to_owned(),
      format!("quote $ {replacement}"),
    ]],
    Some(FixOperation::ReplaceNodeWithLeaf {
      original_json_ast,
      replacement_leaf,
    }) => vec![vec![
      "tree".to_owned(),
      "replace".to_owned(),
      suggestion.definition.clone(),
      "--path".to_owned(),
      format_path(&suggestion.target_path),
      "--expect".to_owned(),
      original_json_ast.clone(),
      "--code".to_owned(),
      format!("quote {replacement_leaf}"),
    ]],
    Some(FixOperation::SpliceDo) => {
      let mut head_path = suggestion.target_path.clone();
      head_path.push(0);
      vec![
        vec![
          "tree".to_owned(),
          "delete".to_owned(),
          suggestion.definition.clone(),
          "--path".to_owned(),
          format_path(&head_path),
          "--expect".to_owned(),
          "quote do".to_owned(),
        ],
        vec![
          "tree".to_owned(),
          "unwrap".to_owned(),
          suggestion.definition.clone(),
          "--path".to_owned(),
          format_path(&suggestion.target_path),
        ],
      ]
    }
    Some(FixOperation::DeleteNode { original }) => vec![vec![
      "tree".to_owned(),
      "delete".to_owned(),
      suggestion.definition.clone(),
      "--path".to_owned(),
      format_path(&suggestion.target_path),
      "--expect".to_owned(),
      format!("quote $ {original}"),
    ]],
    Some(FixOperation::ReplaceImports { code }) => vec![vec![
      "edit".to_owned(),
      "imports".to_owned(),
      suggestion.definition.clone(),
      "--code".to_owned(),
      code.clone(),
    ]],
    Some(FixOperation::ReplaceExamples { code }) => vec![vec![
      "edit".to_owned(),
      "meta".to_owned(),
      suggestion.definition.clone(),
      "--examples".to_owned(),
      "--code".to_owned(),
      code.clone(),
    ]],
    Some(FixOperation::ReplaceTest { name, tags, code }) => {
      let mut args = vec![
        "edit".to_owned(),
        "add-test".to_owned(),
        suggestion.definition.clone(),
        name.clone(),
        "--code".to_owned(),
        code.clone(),
        "--overwrite".to_owned(),
      ];
      if !tags.is_empty() {
        args.push("--tags".to_owned());
        args.push(tags.clone());
      }
      vec![args]
    }
    Some(FixOperation::ReplaceSchema { code }) => vec![vec![
      "edit".to_owned(),
      "schema".to_owned(),
      suggestion.definition.clone(),
      "--code".to_owned(),
      code.clone(),
    ]],
    Some(FixOperation::ReplaceDefinition { code }) => vec![vec![
      "edit".to_owned(),
      "def".to_owned(),
      suggestion.definition.clone(),
      "--code".to_owned(),
      code.clone(),
      "--overwrite".to_owned(),
    ]],
    Some(FixOperation::RenameDefinition { new_name }) => vec![vec![
      "edit".to_owned(),
      "rename".to_owned(),
      suggestion.definition.clone(),
      new_name.clone(),
    ]],
    None => vec![],
  }
}

/// Require an inspectable, clean VCS boundary unless the caller explicitly opts out.
pub(super) fn guard_git_worktree(snapshot_file: &str, allow_dirty: bool, allow_no_vcs: bool) -> Result<(), String> {
  let project_dir = Path::new(snapshot_file).parent().unwrap_or_else(|| Path::new("."));
  let probe = Command::new("git")
    .arg("-C")
    .arg(project_dir)
    .args(["rev-parse", "--show-toplevel"])
    .output();
  let Ok(probe) = probe else {
    if allow_no_vcs {
      return Ok(());
    }
    return Err("Cannot verify a Git worktree. Re-run with `--allow-no-vcs` only after reviewing the preview.".to_owned());
  };
  if !probe.status.success() {
    if allow_no_vcs {
      return Ok(());
    }
    return Err("Snapshot is not inside a Git worktree. Re-run with `--allow-no-vcs` only after reviewing the preview.".to_owned());
  }
  if allow_dirty {
    return Ok(());
  }
  let status = Command::new("git")
    .arg("-C")
    .arg(project_dir)
    .args(["status", "--porcelain", "--untracked-files=normal"])
    .output()
    .map_err(|error| format!("Failed to inspect Git worktree: {error}"))?;
  if !status.status.success() {
    return Err(format!(
      "Failed to inspect Git worktree: {}",
      String::from_utf8_lossy(&status.stderr).trim_end()
    ));
  }
  if !status.stdout.is_empty() {
    return Err("Git worktree is dirty. Commit/stash changes, or re-run with `--allow-dirty` after reviewing the preview.".to_owned());
  }
  Ok(())
}

/// Render the compact human view without changing the JSON protocol.
pub(super) fn print_human_report(report: &FixReport<'_>) {
  println!(
    "# {}\n",
    if report.data.filters.rule_id == "pattern" {
      "Reviewed structural source rewrites"
    } else {
      "Compiler-guided source fixes"
    }
  );
  println!("- mode: `{}`", report.data.mode);
  println!("- revision: `{}`", report.revision);
  if let Some(preset) = report.data.filters.preset_id {
    println!("- preset: `{preset}`");
  }
  if let Some(coverage) = &report.data.filters.source_coverage {
    println!("- scanned source regions: `{}`", coverage.scanned_regions.join(", "));
    println!("- manual review source regions: `{}`", coverage.manual_review_regions.join(", "));
  }
  if let Some(replacement) = report.data.filters.replacement_name {
    println!("- replacement definition: `{replacement}`");
  }
  println!("- rules: `{}`", report.data.filters.expanded_rule_ids.join(", "));
  println!("- suggestions: `{}`", report.data.suggestions.len());
  println!("- changed: `{}`", report.data.changed);
  if let Some(workflow) = &report.data.workflow {
    println!("- workflow: `{}`", workflow.workflow);
    println!("- workflow status: `{}`", workflow.status);
    println!("- entries: `{}`", workflow.entries.len());
    println!("- review-required source fixes: `{}`", workflow.review_required.source_fixes.len());
    println!(
      "- review-required type findings: `{}`",
      workflow.review_required.type_findings.len()
    );
    println!("- retained type boundaries: `{}`", workflow.retained_type_boundaries.len());
    println!("- FFI boundaries: `{}`", workflow.review_required.ffi_boundaries.len());
    println!("- verification results: `{}`", workflow.verification.results.len());
  }
  for (index, suggestion) in report.data.suggestions.iter().enumerate() {
    println!("\n## Suggestion {}\n", index + 1);
    println!("- applicability: `{}`", suggestion.applicability);
    println!("- rule: `{}`", suggestion.rule_id);
    println!("- definition: `{}`", suggestion.definition);
    println!("- path: `{}`", suggestion.path);
    println!("- message: {}\n", suggestion.message);
    match fix_source_json_to_cirru(&suggestion.original).and_then(|node| markdown_cirru_section(3, "Before", &node, 0)) {
      Ok(section) => println!("{section}"),
      Err(error) => println!("### Before\n\n_Unable to render source preview: {error}_"),
    }
    if let Some(replacement) = &suggestion.replacement {
      match fix_source_json_to_cirru(replacement).and_then(|node| markdown_cirru_section(3, "After", &node, 0)) {
        Ok(section) => println!("\n{section}"),
        Err(error) => println!("\n### After\n\n_Unable to render source preview: {error}_"),
      }
    }
  }
  if report.data.mode == "preview" && report.data.changed {
    println!("\n## Next step\n\nRun `calcit fix --apply` after reviewing this plan.");
  }
  if report.data.mode == "preview" && report.data.filters.rule_id == "pattern" && !report.data.suggestions.is_empty() {
    println!(
      "\n## Next step\n\nReview the pattern/template and every candidate, then repeat the same selection with `--apply --expect-revision '{}'`. Type validation runs before publishing; it does not prove semantic equivalence.",
      report.revision
    );
  }
}
