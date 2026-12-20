use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use crate::cli_args::{FixCommand, WeakTypesCommand};
use calcit_core::calcit::{Calcit, CalcitFnTypeAnnotation, CalcitProc, CalcitTypeAnnotation, LocatedWarning, SchemaKind};
use calcit_core::call_stack::CallStackList;
use calcit_core::data::cirru::code_to_calcit;
use calcit_core::snapshot::Snapshot;
use calcit_core::{program, runner};
use cirru_parser::Cirru;
use md5::{Digest, Md5};
use serde::Serialize;
use serde_json::Value;

use super::common::{cirru_to_json_value, format_path, json_value_to_cirru, markdown_cirru_section};
use super::edit::{load_snapshot, navigate_to_path, run_staged_fix_transaction, snapshot_content_revision};
use super::structured_output::{StructuredOutputFormat, format_json_value_as_edn};
use crate::type_coverage;

const REMOVED_DATA_API_RULE: &str = "removed-data-api-v1";
const REMOVED_DATA_API_DIAGNOSTIC: &str = "E_REMOVED_DATA_API";
const REDUNDANT_DO_RULE: &str = "redundant-do-v1";
const REDUNDANT_DO_DIAGNOSTIC: &str = "FIX_REDUNDANT_DO";
const SINGLE_EXPRESSION_DO_RULE: &str = "single-expression-do-v1";
const SINGLE_EXPRESSION_DO_DIAGNOSTIC: &str = "FIX_SINGLE_EXPRESSION_DO";
const NAMED_ENUM_CONSTRUCTOR_RULE: &str = "named-enum-constructor-v1";
const NAMED_ENUM_CONSTRUCTOR_DIAGNOSTIC: &str = "FIX_NAMED_ENUM_CONSTRUCTOR";
const NAMED_STRUCT_CONSTRUCTOR_RULE: &str = "named-struct-constructor-v1";
const NAMED_STRUCT_CONSTRUCTOR_DIAGNOSTIC: &str = "FIX_NAMED_STRUCT_CONSTRUCTOR";
const CORE_OPTION_METHOD_RULE: &str = "core-option-method-v1";
const CORE_OPTION_METHOD_DIAGNOSTIC: &str = "FIX_CORE_OPTION_METHOD";
const CORE_RESULT_METHOD_RULE: &str = "core-result-method-v1";
const CORE_RESULT_METHOD_DIAGNOSTIC: &str = "FIX_CORE_RESULT_METHOD";
const CORE_IDENTITY_CONVERSION_RULE: &str = "core-identity-conversion-v1";
const CORE_IDENTITY_CONVERSION_DIAGNOSTIC: &str = "FIX_CORE_IDENTITY_CONVERSION";
const RENAME_DEFINITION_RULE: &str = "rename-definition-v1";
const RENAME_DEFINITION_DIAGNOSTIC: &str = "REFACTOR_RENAME_DEFINITION";
const RENAME_LOCAL_RULE: &str = "rename-local-v1";
const RENAME_LOCAL_DIAGNOSTIC: &str = "REFACTOR_RENAME_LOCAL";
const VALUE_TO_ZERO_ARG_FN_RULE: &str = "value-to-zero-arg-fn-v1";
const VALUE_TO_ZERO_ARG_FN_DIAGNOSTIC: &str = "REFACTOR_VALUE_TO_ZERO_ARG_FN";
const SYNTHESIZE_SCHEMA_RULE: &str = "synthesize-schema-v1";
const SYNTHESIZE_SCHEMA_DIAGNOSTIC: &str = "REFACTOR_SYNTHESIZE_SCHEMA";
const SPREAD_CALL_PROOF_RULE: &str = "spread-call-proof-v1";
const SPREAD_CALL_PROOF_DIAGNOSTIC: &str = "REFACTOR_SPREAD_CALL";
const UNSAFE_COERCE_BOUNDARY_RULE: &str = "unsafe-coerce-boundary-v1";
const UNSAFE_COERCE_BOUNDARY_DIAGNOSTIC: &str = "E_UNSCOPED_UNSAFE_COERCE";
const ASSERT_TYPE_PROOF_RULE: &str = "assert-type-proof-v1";
const ASSERT_TYPE_PROOF_DIAGNOSTIC: &str = "E_ASSERT_TYPE_UNPROVEN";
const CONCRETE_RETURN_PROOF_RULE: &str = "concrete-return-proof-v1";
const CONCRETE_RETURN_PROOF_DIAGNOSTIC: &str = "E_FN_RETURN_UNPROVEN";
const CALLABLE_CONTRACT_PROOF_RULE: &str = "callable-contract-proof-v1";
const NOMINAL_WRITE_PROOF_RULE: &str = "nominal-write-proof-v1";
const OPTIONAL_PARAMETERS_RULE: &str = "optional-parameters-v1";
const CORE_ABSENCE_RULE: &str = "core-absence-to-public-v1";
const LEGACY_COMMENT_NIL_RULE: &str = "legacy-comment-nil-v1";
const LEGACY_COMMENT_NIL_DIAGNOSTIC: &str = "E_LEGACY_NIL_USAGE";
const REDUNDANT_HINT_FN_RULE: &str = "redundant-hint-fn-v1";
const REDUNDANT_HINT_FN_DIAGNOSTIC: &str = "W_REDUNDANT_HINT_FN";
const JS_FFI_NAMESPACE_RULE: &str = "js-ffi-namespace-v1";
const JS_FFI_NAMESPACE_DIAGNOSTIC: &str = "FIX_JS_FFI_NAMESPACE";
const CORE_ABSENCE_DIAGNOSTIC: &str = "FIX_CORE_ABSENCE_TO_PUBLIC";
const SURFACE_LATEST_V1_PRESET: &str = "surface-latest-v1";
const SURFACE_LATEST_V2_PRESET: &str = "surface-latest-v2";
const CORE_API_028_V1_PRESET: &str = "core-api-0.28-v1";
const CORE_API_029_V1_PRESET: &str = "core-api-0.29-v1";
const AVAILABLE_RULES: [&str; 5] = [
  REMOVED_DATA_API_RULE,
  NAMED_ENUM_CONSTRUCTOR_RULE,
  NAMED_STRUCT_CONSTRUCTOR_RULE,
  REDUNDANT_DO_RULE,
  SINGLE_EXPRESSION_DO_RULE,
];
const SURFACE_LATEST_V1_RULES: [&str; 4] = [
  REMOVED_DATA_API_RULE,
  NAMED_ENUM_CONSTRUCTOR_RULE,
  NAMED_STRUCT_CONSTRUCTOR_RULE,
  REDUNDANT_DO_RULE,
];
const SURFACE_LATEST_V2_RULES: [&str; 5] = [
  REMOVED_DATA_API_RULE,
  NAMED_ENUM_CONSTRUCTOR_RULE,
  NAMED_STRUCT_CONSTRUCTOR_RULE,
  REDUNDANT_DO_RULE,
  SINGLE_EXPRESSION_DO_RULE,
];
// These proven renames replace leaves only, so nested calls retain their source paths.
const CORE_API_028_V1_RULES: [&str; 1] = [CORE_IDENTITY_CONVERSION_RULE];
// The 0.29 preset keeps every 0.28 rule this CLI still ships; its Ref constructor
// rename was retired with `defatom` in 0.31.0.
const CORE_API_029_V1_RULES: [&str; 1] = [CORE_IDENTITY_CONVERSION_RULE];

#[derive(Debug, Clone, PartialEq, Eq)]
enum FixOperation {
  ReplaceLeaf {
    original: String,
    replacement: String,
  },
  WrapLeafCall {
    original: String,
  },
  ReplaceNode {
    original: String,
    replacement: String,
  },
  /// Replace a list node guard-checked by exact JSON AST with a single syntax leaf.
  ReplaceNodeWithLeaf {
    original_json_ast: String,
    replacement_leaf: String,
  },
  SpliceDo,
  /// Remove one list node, guarded by its exact source.
  DeleteNode {
    original: String,
  },
  ReplaceImports {
    code: String,
  },
  ReplaceExamples {
    code: String,
  },
  ReplaceTest {
    name: String,
    tags: String,
    code: String,
  },
  ReplaceSchema {
    code: String,
  },
  ReplaceDefinition {
    code: String,
  },
  RenameDefinition {
    new_name: String,
  },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct FixSuggestion {
  rule_id: &'static str,
  #[serde(skip_serializing_if = "str::is_empty")]
  diagnostic_code: &'static str,
  semantic_layer: &'static str,
  source_file: String,
  definition: String,
  path: String,
  fingerprint: String,
  origin_chain: Vec<Value>,
  original: Value,
  replacement: Option<Value>,
  applicability: &'static str,
  message: String,
  #[serde(skip)]
  target_path: Vec<usize>,
  #[serde(skip)]
  operation: Option<FixOperation>,
}

#[derive(Debug, Serialize)]
struct FixReport<'a> {
  schema_version: u8,
  command: &'static str,
  revision: &'a str,
  data: FixReportData<'a>,
  diagnostics: Vec<Value>,
  next: Vec<Value>,
}

#[derive(Debug, Serialize)]
struct FixReportData<'a> {
  mode: &'static str,
  filters: FixFilters<'a>,
  changed: bool,
  new_revision: &'a str,
  validation: FixValidation,
  suggestions: &'a [FixSuggestion],
  #[serde(skip_serializing_if = "Option::is_none")]
  workflow: Option<StrictWorkflowManifest>,
}

#[derive(Debug, Serialize)]
struct FixValidation {
  status: &'static str,
  staged_scope_preprocess: bool,
  checked_operations: usize,
}

#[derive(Debug, Serialize)]
struct FixFilters<'a> {
  namespace: Option<&'a str>,
  definition: Option<&'a str>,
  replacement_name: Option<&'a str>,
  rule_id: &'a str,
  preset_id: Option<&'a str>,
  expanded_rule_ids: Vec<&'static str>,
  expanded_rules: Vec<FixRuleMetadata>,
  #[serde(skip_serializing_if = "Option::is_none")]
  source_coverage: Option<FixSourceCoverage>,
}

#[derive(Debug, Serialize)]
struct FixSourceCoverage {
  scanned_regions: &'static [&'static str],
  manual_review_regions: &'static [&'static str],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
struct FixRuleMetadata {
  rule_id: &'static str,
  diagnostic_code: &'static str,
  evidence_source: &'static str,
  lifecycle: &'static str,
  source_version_required: bool,
}

mod absence;
mod compiler_review;
mod core_migrations;
mod effect_features;
mod local_rename;
mod macro_context;
mod named_constructor;
mod refactor;
mod report;
pub(crate) mod schema_synthesis;
mod spread_call;
mod strict_workflow;
mod structural_rewrite;
mod surface_rules;
#[cfg(test)]
mod tests;

pub(crate) use local_rename::{SOURCE_SCOPE_HEADS, source_reference_paths};

use core_migrations::{
  CoreNominalMethodKind, method_source_context_is_stable, plan_attached_fixes, plan_core_identity_conversion_fixes,
  plan_core_nominal_method_fixes, plan_js_ffi_namespace_fixes, plan_removed_data_api_fixes,
  preserves_nominal_method_call_through_macro, supports_attached_migrations,
};
use effect_features::{EFFECT_FEATURES_DIAGNOSTIC, EFFECT_FEATURES_RULE};
use named_constructor::{NominalKind, imported_definition_target, plan_named_constructor_fixes, plan_named_constructor_source};
use refactor::{
  AttachedSourceRewrite, cirru_contains_target_reference, plan_definition_rename, plan_value_to_zero_arg_fn,
  replace_attached_source_node, replace_attached_source_tree, semantic_rename_warning_identities,
};
use report::{
  emit_fix_report, fix_rule_metadata, fix_scope_args, guard_git_worktree, selected_rule_ids, suggestion_operations, validate_options,
};
use schema_synthesis::plan_schema_synthesis;
use strict_workflow::{
  StrictWorkflowManifest, StrictWorkflowResume, StrictWorkflowReviewRequired, StrictWorkflowSafeFixes, StrictWorkflowSourceReview,
  StrictWorkflowVerification, run_strict_workflow_verification, strict_verification_exit, strict_verification_summary,
  strict_workflow_commands, strict_workflow_entries, strict_workflow_type_findings, summarize_macro_diagnostics,
};
use surface_rules::{
  plan_attached_do_rewrite, plan_legacy_comment_nil_fixes, plan_redundant_do_fixes, plan_redundant_hint_fn_fixes,
  plan_single_expression_do_fixes, splice_redundant_do_children, unwrap_single_expression_do,
};

/// Plan deterministic source migrations, validate them on a staged Snapshot, and optionally commit them atomically.
pub fn handle_fix_command(
  options: &FixCommand,
  compiled_snapshot: &Snapshot,
  project_namespaces: &HashSet<String>,
  snapshot_file: &str,
) -> Result<(), String> {
  if options.summary_only
    && (options.workflow.as_deref() != Some("strict") || !options.verify || options.pattern.is_some() || options.replacement.is_some())
  {
    return Err("fix --summary-only requires --workflow strict --verify".to_owned());
  }
  let _output_guard = crate::ProgramOutputGuard::new(true, options.summary_only);
  let _macro_diagnostic_guard = options.summary_only.then(crate::injection::MacroDiagnosticCaptureGuard::new);
  if options.pattern.is_some() || options.replacement.is_some() {
    return structural_rewrite::handle_pattern_rewrite(options, compiled_snapshot, project_namespaces, snapshot_file);
  }
  validate_options(options)?;
  // A whole-project plan covers definitions from every named entry, so it has
  // no single host target. Entry-scoped checks still enforce their own target.
  let _target_scope = FixTargetScope::new(options.ns.is_none());
  let _type_slot_scope = EntryTypeSlotScope::new(options.ns.is_none(), compiled_snapshot, project_namespaces)?;
  let selected_rules = selected_rule_ids(options);
  let source_snapshot = load_snapshot(snapshot_file)?;
  let source_content = fs::read_to_string(snapshot_file).map_err(|error| format!("Failed to read {snapshot_file}: {error}"))?;
  let revision = snapshot_content_revision(&source_content);
  if let Some(expected) = options.expect_revision.as_deref()
    && expected != revision
  {
    return Err(format!(
      "Snapshot revision mismatch: expected '{expected}', current revision is '{revision}'. Re-run `calcit fix` and review the new plan."
    ));
  }

  let semantic_rename = selected_rules.contains(&RENAME_DEFINITION_RULE);
  let local_rename = selected_rules.contains(&RENAME_LOCAL_RULE);
  let value_to_zero_arg_fn = selected_rules.contains(&VALUE_TO_ZERO_ARG_FN_RULE);
  let schema_synthesis = selected_rules.contains(&SYNTHESIZE_SCHEMA_RULE);
  let effect_features = selected_rules.contains(&EFFECT_FEATURES_RULE);
  let legacy_comment_nil = selected_rules.contains(&LEGACY_COMMENT_NIL_RULE);
  let semantic_refactor = semantic_rename || value_to_zero_arg_fn || local_rename;
  let migration_rule = semantic_refactor || schema_synthesis || options.workflow.is_some();
  let validation_only = std::env::var("CALCIT_FIX_VALIDATE_ONLY").as_deref() == Ok("1");
  let project_definitions = if (semantic_refactor && !local_rename) || schema_synthesis || effect_features {
    select_project_definitions(compiled_snapshot, project_namespaces)?
  } else {
    select_definitions(options, compiled_snapshot, project_namespaces)?
  };
  let mut selected_definitions = if schema_synthesis && validation_only {
    select_definitions(options, compiled_snapshot, project_namespaces)?
  } else {
    project_definitions.clone()
  };
  // Stable: definitions keep their sorted order within each owning entry.
  selected_definitions.sort_by_key(|(namespace, definition)| definition_entry_rank(namespace, definition));
  let mut boundary_suggestions = Vec::new();
  let mut boundary_diagnostics = Vec::new();
  let review_rule = selected_rules.iter().copied().find(|rule| {
    matches!(
      *rule,
      UNSAFE_COERCE_BOUNDARY_RULE
        | ASSERT_TYPE_PROOF_RULE
        | CONCRETE_RETURN_PROOF_RULE
        | CALLABLE_CONTRACT_PROOF_RULE
        | NOMINAL_WRITE_PROOF_RULE
    )
  });
  // Features propagate to callers, so the plan needs every typed project
  // function's summary, not only the selected ones.
  if effect_features && !validation_only {
    runner::preprocess::start_effect_summaries();
  }
  let mut blocking_advisories = Vec::new();
  let mut audit_warnings = Vec::new();
  let warnings = if selected_rules.contains(&CORE_ABSENCE_RULE) && !validation_only {
    // Old arities can fail before a migration plan exists. Retain those errors
    // as review diagnostics; missing compiler evidence cannot authorize a fix.
    with_legacy_migration_mode(|| {
      let warnings = RefCell::new(Vec::new());
      for (namespace, definition) in &selected_definitions {
        if let Err(error) = with_definition_entry_context(namespace, definition, || {
          runner::preprocess::ensure_ns_def_compiled(namespace, definition, &warnings, &CallStackList::default())
        }) {
          boundary_diagnostics.push(compiler_review::boundary_diagnostic(&error, &format!("{namespace}/{definition}")));
        }
      }
      warnings.into_inner()
    })
  } else if let Some(rule) = review_rule.filter(|_| !validation_only) {
    // Planning needs legacy migration evidence even when a later proof pass
    // stops early. Read-only verification checks current semantics instead:
    // compatibility compilation can change typed macro execution (#2199).
    let migration_warnings = if options.workflow.is_some() {
      let mut collect_warnings = || {
        let warnings = RefCell::new(Vec::new());
        for (namespace, definition) in &selected_definitions {
          if let Err(error) = with_definition_entry_context(namespace, definition, || {
            runner::preprocess::ensure_ns_def_compiled(namespace, definition, &warnings, &CallStackList::default())
          }) {
            // Keep declaration conflicts and compiler contradictions even when
            // a later source-proof pass cannot replay the failing definition.
            let owner = error.location.as_ref().map_or_else(
              || format!("{namespace}/{definition}"),
              |location| format!("{}/{}", location.ns, location.def),
            );
            let diagnostic = compiler_review::boundary_diagnostic(&error, &owner);
            if !boundary_diagnostics.contains(&diagnostic) {
              boundary_diagnostics.push(diagnostic);
            }
          }
        }
        warnings.into_inner()
      };
      Some(if options.verify {
        collect_warnings()
      } else {
        with_legacy_migration_mode(collect_warnings)
      })
    } else {
      None
    };
    let review = compiler_review::compile_boundary_review(
      &source_snapshot,
      snapshot_file,
      &selected_definitions,
      rule,
      options.workflow.is_some(),
    )?;
    boundary_suggestions = review.suggestions;
    for diagnostic in review.diagnostics {
      if !boundary_diagnostics.contains(&diagnostic) {
        boundary_diagnostics.push(diagnostic);
      }
    }
    migration_warnings.unwrap_or(review.warnings)
  } else if validation_only {
    let warnings = compile_selected_definitions(&selected_definitions)?;
    if selected_rules.contains(&REDUNDANT_HINT_FN_RULE) {
      blocking_advisories = runner::preprocess::split_blocking_advisories(runner::preprocess::take_advisories()).0;
      if runner::preprocess::default_proof_enabled() {
        let proof_warnings = RefCell::new(Vec::new());
        runner::preprocess::check_with_default_proof(&proof_warnings, || {
          for (namespace, definition) in &selected_definitions {
            with_definition_entry_context(namespace, definition, || {
              runner::preprocess::ensure_ns_def_compiled(namespace, definition, &proof_warnings, &CallStackList::default())
            })
            .map_err(|failure| format!("Failed to preprocess fix target {namespace}/{definition}: {failure}"))?;
          }
          Ok::<_, String>(())
        })?;
        drop(runner::preprocess::take_advisories());
        audit_warnings = proof_warnings.into_inner();
      }
    }
    warnings
  } else if local_rename {
    // The planner proves the renamed definition itself; the original may not
    // preprocess when its old name is now read as a builtin (#2049).
    vec![]
  } else if migration_rule || legacy_comment_nil {
    compile_selected_definitions_for_migration(&selected_definitions)?
  } else {
    compile_selected_definitions(&selected_definitions)?
  };
  let mut semantic_warning_identities = if semantic_rename {
    Some(semantic_rename_warning_identities(
      &warnings,
      options.ns.as_deref().expect("semantic rename requires namespace"),
      options.definition.as_deref().expect("semantic rename requires definition"),
      options.replacement_name.as_deref().expect("semantic rename requires replacement"),
    ))
  } else if value_to_zero_arg_fn || schema_synthesis || local_rename {
    Some(warning_identities(&warnings))
  } else {
    None
  };
  let mut suggestions = boundary_suggestions;
  if selected_rules.contains(&SPREAD_CALL_PROOF_RULE) {
    suggestions.extend(spread_call::plan_spread_call_fixes(
      &source_snapshot,
      snapshot_file,
      &selected_definitions,
    )?);
  }
  if semantic_rename {
    suggestions.extend(plan_definition_rename(
      options,
      &source_snapshot,
      snapshot_file,
      &project_definitions,
    )?);
  } else if local_rename {
    let namespace = options.ns.as_deref().expect("local rename requires namespace");
    let definition = options.definition.as_deref().expect("local rename requires definition");
    let at = super::common::parse_path(options.at.as_deref().expect("local rename requires --at"))?;
    let file = source_snapshot
      .files
      .get(namespace)
      .ok_or_else(|| format!("Local rename namespace `{namespace}` is not an editable project namespace."))?;
    let imports = program::extract_import_map(&file.ns.code, namespace)?;
    let mut is_macro = local_rename::macro_head_cache(|head: &str| {
      if !super::edit::definition_head_is_macro(snapshot_file, &source_snapshot, namespace, head)? {
        return Ok(local_rename::MacroHead::Plain);
      }
      // Unqualified heads that are neither local definitions nor imports resolve to core.
      let core = !head.contains('/') && !file.defs.contains_key(head) && !imports.contains_key(head);
      Ok(if core {
        local_rename::MacroHead::Core
      } else {
        local_rename::MacroHead::Other
      })
    });
    let plan = local_rename::plan_local_rename(
      namespace,
      definition,
      &at,
      options.replacement_name.as_deref().expect("local rename requires --to"),
      &source_snapshot,
      snapshot_file,
      &mut is_macro,
    )?;
    // Staged validation recompiles the renamed definition and must reproduce these warnings.
    if !validation_only {
      semantic_warning_identities = Some(warning_identities(&plan.warnings));
    }
    suggestions.extend(plan.suggestions);
  } else if value_to_zero_arg_fn {
    suggestions.extend(plan_value_to_zero_arg_fn(
      options,
      &source_snapshot,
      snapshot_file,
      &selected_definitions,
    )?);
  } else if schema_synthesis {
    suggestions.extend(plan_schema_synthesis(
      options,
      &source_snapshot,
      snapshot_file,
      &project_definitions,
    )?);
  } else if selected_rules.contains(&REMOVED_DATA_API_RULE) {
    suggestions.extend(plan_removed_data_api_fixes(options, &source_snapshot, snapshot_file, &warnings)?);
  }
  if selected_rules.contains(&CORE_OPTION_METHOD_RULE) {
    suggestions.extend(plan_core_nominal_method_fixes(
      &source_snapshot,
      snapshot_file,
      &selected_definitions,
      CoreNominalMethodKind::Option,
    )?);
  }
  if selected_rules.contains(&CORE_RESULT_METHOD_RULE) {
    suggestions.extend(plan_core_nominal_method_fixes(
      &source_snapshot,
      snapshot_file,
      &selected_definitions,
      CoreNominalMethodKind::Result,
    )?);
  }
  if selected_rules.contains(&CORE_IDENTITY_CONVERSION_RULE) {
    suggestions.extend(plan_core_identity_conversion_fixes(
      &source_snapshot,
      snapshot_file,
      &selected_definitions,
    )?);
  }
  if selected_rules.contains(&CORE_ABSENCE_RULE) {
    suggestions.extend(absence::plan(&source_snapshot, snapshot_file, &selected_definitions)?);
  }
  if selected_rules.contains(&LEGACY_COMMENT_NIL_RULE) {
    suggestions.extend(plan_legacy_comment_nil_fixes(
      &source_snapshot,
      snapshot_file,
      &selected_definitions,
    )?);
  }
  if effect_features && !validation_only {
    let summaries = runner::preprocess::take_effect_summaries();
    suggestions.extend(effect_features::plan(options, &source_snapshot, snapshot_file, &summaries)?);
  }
  if selected_rules.contains(&REDUNDANT_HINT_FN_RULE) {
    suggestions.extend(plan_redundant_hint_fn_fixes(
      &source_snapshot,
      snapshot_file,
      &selected_definitions,
    )?);
  }
  if selected_rules.contains(&JS_FFI_NAMESPACE_RULE) {
    suggestions.extend(plan_js_ffi_namespace_fixes(&source_snapshot, snapshot_file, &selected_definitions));
  }
  let mut constructor_kinds = Vec::new();
  if selected_rules.contains(&NAMED_ENUM_CONSTRUCTOR_RULE) {
    constructor_kinds.push(NominalKind::Enum);
  }
  if selected_rules.contains(&NAMED_STRUCT_CONSTRUCTOR_RULE) {
    constructor_kinds.push(NominalKind::Struct);
  }
  if options.include_attached {
    suggestions.extend(plan_attached_fixes(
      &source_snapshot,
      snapshot_file,
      &selected_definitions,
      &selected_rules,
    )?);
  }
  let compose_redundant_do = selected_rules.contains(&REDUNDANT_DO_RULE);
  let compose_single_expression_do = selected_rules.contains(&SINGLE_EXPRESSION_DO_RULE);
  let mut constructor_regions = Vec::new();
  if !constructor_kinds.is_empty() {
    let constructor_suggestions = plan_named_constructor_fixes(
      &source_snapshot,
      snapshot_file,
      &selected_definitions,
      &constructor_kinds,
      compose_redundant_do,
      compose_single_expression_do,
    )?;
    constructor_regions.extend(
      constructor_suggestions
        .iter()
        .map(|suggestion| (suggestion.definition.clone(), suggestion.target_path.clone())),
    );
    suggestions.extend(constructor_suggestions);
  }
  let redundant_do_suggestions = if compose_redundant_do {
    plan_redundant_do_fixes(&source_snapshot, snapshot_file, &selected_definitions, &constructor_regions)?
  } else {
    vec![]
  };
  let redundant_do_regions = redundant_do_suggestions
    .iter()
    .map(|suggestion| (suggestion.definition.clone(), suggestion.target_path.clone()))
    .collect::<Vec<_>>();
  if compose_single_expression_do {
    suggestions.extend(plan_single_expression_do_fixes(
      &source_snapshot,
      snapshot_file,
      &selected_definitions,
      &constructor_regions,
      &redundant_do_regions,
    )?);
  }
  suggestions.extend(redundant_do_suggestions);
  if compose_single_expression_do {
    suggestions.sort_by(|left, right| {
      left
        .definition
        .cmp(&right.definition)
        .then_with(|| right.target_path.cmp(&left.target_path))
        .then_with(|| left.rule_id.cmp(right.rule_id))
    });
  }
  let operations = suggestions.iter().flat_map(suggestion_operations).collect::<Vec<_>>();

  if validation_only {
    if suggestions.iter().any(|suggestion| suggestion.operation.is_some()) {
      return Err("Staged fix validation found an applicable migration that was not removed.".to_owned());
    }
    let unexpected = if semantic_refactor || schema_synthesis {
      println!(
        "{}",
        serde_json::to_string(semantic_warning_identities.as_deref().unwrap_or_default())
          .map_err(|error| format!("Failed to encode staged semantic-rename warnings: {error}"))?
      );
      vec![]
    } else if options.workflow.is_some() {
      vec![]
    } else {
      let mut combined = warnings
        .iter()
        .chain(audit_warnings.iter())
        .filter(|warning| warning.code() != Some(REMOVED_DATA_API_DIAGNOSTIC))
        // Helper calls left for review keep their own warning; they are what
        // `core-option-method-v1` reports, not an effect of the staged fix.
        .filter(|warning| warning.code() != Some("E_OPTION_HELPER_CALL"))
        // Ambiguous `;nil` / untouched `%::` forms left for manual or follow-up
        // rules emit `E_REMOVED_CORE_FUNCTION` once removed in 0.48.0; allow
        // staged migration rules/presets to validate without blaming those sites.
        .filter(|warning| {
          !(warning.code() == Some("E_REMOVED_CORE_FUNCTION")
            && (warning.to_string().contains("unknown `;nil`") || warning.to_string().contains("unknown `%::`")))
        })
        .chain(blocking_advisories.iter())
        .map(ToString::to_string)
        .collect::<Vec<_>>();
      let mut seen = HashSet::new();
      combined.retain(|item| seen.insert(item.clone()));
      combined
    };
    if !unexpected.is_empty() {
      return Err(format!(
        "Staged fix validation produced unrelated compiler warnings:\n{}",
        unexpected.join("\n")
      ));
    }
    return Ok(());
  }

  if options.apply && !operations.is_empty() {
    guard_git_worktree(snapshot_file, options.allow_dirty, options.allow_no_vcs)?;
  }
  let dry_run = !options.apply;
  let validation_args = fix_scope_args(options);
  let transaction = run_staged_fix_transaction(
    Path::new(snapshot_file),
    &operations,
    Some(&revision),
    dry_run,
    compiled_snapshot.active_entry_name(),
    &validation_args,
    semantic_warning_identities.as_deref(),
  )?;

  let mode = if options.verify {
    "verify"
  } else if options.apply {
    "apply"
  } else {
    "preview"
  };
  // Source-proof review is independent of later child-report transport errors.
  let compiler_review_required = !boundary_diagnostics.is_empty();
  let mut workflow_failed = false;
  let workflow = if options.workflow.as_deref() == Some("strict") {
    let mut commands = strict_workflow_commands(snapshot_file, &source_snapshot);
    if options.summary_only {
      for (scope, args) in &mut commands {
        if scope.starts_with("entry:") {
          args.push("--summary-only".to_owned());
        }
      }
    }
    let mut active_entries = source_snapshot.entries.keys().cloned().collect::<Vec<_>>();
    active_entries.sort();
    let preflight = crate::verification::collect_preflight(&source_snapshot, snapshot_file, &revision, &active_entries)?;
    let results = if options.verify {
      run_strict_workflow_verification(&commands)?
    } else {
      Vec::new()
    };
    for result in &results {
      if let Some(diagnostics) = result.report["diagnostics"].as_array() {
        for diagnostic in diagnostics.iter().filter(|diagnostic| diagnostic["code"] == "E_WORKFLOW_OUTPUT") {
          boundary_diagnostics.push(diagnostic.clone());
        }
      }
    }
    workflow_failed = options.verify
      && (!boundary_diagnostics.is_empty()
        || !operations.is_empty()
        || preflight.is_failed()
        || results.iter().any(|result| result.status != "passed"));
    if options.summary_only {
      let fixes: Vec<_> = suggestions
        .iter()
        .filter(|s| s.operation.is_some())
        .map(|s| {
          serde_json::json!({
            "rule_id": s.rule_id, "definition": s.definition, "path": s.path
          })
        })
        .collect();
      let scopes: Vec<_> = results.iter().map(strict_verification_summary).collect();
      let macro_diagnostics = summarize_macro_diagnostics(crate::injection::take_captured_macro_diagnostics());
      let summary = serde_json::json!({
        "schema_version": 1, "command": "fix", "revision": revision,
        "data": {"summary_only": true, "workflow": {"status": if workflow_failed { "failed" } else { "passed" },
          "preflight": preflight.summary(), "verification": {"results": scopes}, "pending_fixes": fixes,
          "macro_diagnostics": macro_diagnostics}},
        "diagnostics": boundary_diagnostics
      });
      match StructuredOutputFormat::parse(&options.format, "fix")? {
        StructuredOutputFormat::Json => println!("{summary}"),
        StructuredOutputFormat::Edn => println!("{}", format_json_value_as_edn(&summary)?),
        StructuredOutputFormat::Human => println!("## Strict verification\n\n```cirru\n{}\n```", format_json_value_as_edn(&summary)?),
      }
      return strict_verification_exit(workflow_failed);
    }
    let type_evidence = strict_workflow_type_findings(&source_snapshot)?;
    let resume_revision = if options.apply {
      transaction.new_revision.clone()
    } else {
      transaction.original_revision.clone()
    };
    Some(StrictWorkflowManifest {
      workflow: "strict-v1",
      mode,
      status: if workflow_failed {
        "failed"
      } else if !boundary_diagnostics.is_empty() {
        "requires-review"
      } else if options.verify {
        "passed"
      } else if options.apply {
        "applied"
      } else {
        "planned"
      },
      entries: strict_workflow_entries(&source_snapshot),
      safe_fixes: StrictWorkflowSafeFixes {
        preset: SURFACE_LATEST_V2_PRESET,
        suggestions: operations.len(),
        status: if operations.is_empty() {
          "clear"
        } else if options.apply {
          "applied"
        } else {
          "pending"
        },
      },
      review_required: StrictWorkflowReviewRequired {
        source_fixes: suggestions
          .iter()
          .filter(|suggestion| suggestion.operation.is_none())
          .map(|suggestion| StrictWorkflowSourceReview {
            rule_id: suggestion.rule_id,
            definition: suggestion.definition.clone(),
            path: suggestion.path.clone(),
            message: suggestion.message.clone(),
          })
          .collect(),
        type_findings: type_evidence.review_required,
        ffi_boundaries: type_evidence.ffi_boundaries,
        schema_candidates: type_evidence.schema_candidates,
        structural_candidates: type_evidence.structural_candidates,
      },
      retained_type_boundaries: type_evidence.retained_boundaries,
      preflight,
      verification: StrictWorkflowVerification {
        commands: commands
          .iter()
          .map(|(_, arguments)| std::iter::once("calcit".to_owned()).chain(arguments.iter().cloned()).collect())
          .collect(),
        results,
        external_commands: Vec::new(),
      },
      resume: StrictWorkflowResume {
        revision: resume_revision.clone(),
        apply_command: vec![
          "calcit".to_owned(),
          snapshot_file.to_owned(),
          "fix".to_owned(),
          "--workflow".to_owned(),
          "strict".to_owned(),
          "--apply".to_owned(),
          "--expect-revision".to_owned(),
          resume_revision,
          "--format".to_owned(),
          "edn".to_owned(),
        ],
      },
    })
  } else {
    None
  };
  let expanded_rules = selected_rules.iter().copied().map(fix_rule_metadata).collect();
  let report = FixReport {
    schema_version: 1,
    command: "fix",
    revision: &transaction.original_revision,
    data: FixReportData {
      mode,
      filters: FixFilters {
        namespace: options.ns.as_deref(),
        definition: options.definition.as_deref(),
        replacement_name: options.replacement_name.as_deref(),
        rule_id: options
          .rule
          .as_deref()
          .unwrap_or_else(|| if options.workflow.is_some() { "workflow:strict" } else { "all" }),
        preset_id: options.preset.as_deref(),
        expanded_rule_ids: selected_rules,
        expanded_rules,
        source_coverage: (options.include_attached
          || options.workflow.is_some()
          || matches!(options.preset.as_deref(), Some(CORE_API_028_V1_PRESET | CORE_API_029_V1_PRESET))
          || matches!(
            options.rule.as_deref(),
            Some(
              SPREAD_CALL_PROOF_RULE
                | CORE_ABSENCE_RULE
                | UNSAFE_COERCE_BOUNDARY_RULE
                | ASSERT_TYPE_PROOF_RULE
                | CONCRETE_RETURN_PROOF_RULE
                | CALLABLE_CONTRACT_PROOF_RULE
                | NOMINAL_WRITE_PROOF_RULE
            )
          ))
        .then_some(FixSourceCoverage {
          scanned_regions: if options.include_attached {
            &["code", "tests", "examples"]
          } else {
            &["code"]
          },
          manual_review_regions: if options.include_attached { &[] } else { &["tests", "examples"] },
        }),
      },
      changed: transaction.changed,
      new_revision: &transaction.new_revision,
      validation: FixValidation {
        status: if compiler_review_required {
          "requires-review"
        } else if operations.is_empty() {
          "not-needed"
        } else {
          "passed"
        },
        staged_scope_preprocess: !operations.is_empty(),
        checked_operations: operations.len(),
      },
      suggestions: &suggestions,
      workflow,
    },
    diagnostics: boundary_diagnostics,
    next: vec![],
  };

  emit_fix_report(&report, &options.format)?;
  if workflow_failed {
    strict_verification_exit(true)
  } else if !report.diagnostics.is_empty() {
    Err(if options.apply && transaction.changed {
      "Compiler proof review required; only the reported safe migrations were applied. Review the remaining input evidence or lexical boundary; no proof repair, cast or FFI permission was inserted."
    } else {
      "Compiler proof review required; the source is unchanged. Review the reported input evidence or lexical boundary without automatically adding casts or granting FFI permission."
    }.to_owned())
  } else {
    Ok(())
  }
}

struct FixTargetScope(Option<calcit_core::snapshot::SnapshotTarget>);

impl FixTargetScope {
  fn new(whole_project: bool) -> Option<Self> {
    if whole_project {
      let previous = program::active_entry_target();
      program::configure_entry_target(None);
      Some(Self(previous))
    } else {
      None
    }
  }
}

impl Drop for FixTargetScope {
  fn drop(&mut self) {
    program::configure_entry_target(self.0);
  }
}

thread_local! {
  static ENTRY_TYPE_SLOT_PLAN: RefCell<Option<EntryTypeSlotPlan>> = const { RefCell::new(None) };
}

/// Whole-project analysis spans every entry, so each definition is checked with
/// the type-slot bindings of the entry that reaches it instead of the outer
/// `--entry` (#2452). Owners follow the default entry first, then entry names.
struct EntryTypeSlotPlan {
  bindings: Vec<std::collections::HashMap<String, String>>,
  owners: std::collections::HashMap<(String, String), usize>,
  current: Option<usize>,
}

struct EntryTypeSlotScope(std::collections::HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>);

impl EntryTypeSlotScope {
  /// Install a per-definition plan for a whole-project run with several entries.
  fn new(whole_project: bool, snapshot: &Snapshot, project_namespaces: &HashSet<String>) -> Result<Option<Self>, String> {
    if !whole_project || snapshot.entries.len() < 2 {
      return Ok(None);
    }
    let mut names = snapshot.entries.keys().cloned().collect::<Vec<_>>();
    names.sort_by_key(|name| (name != calcit_core::snapshot::DEFAULT_ENTRY_NAME, name.clone()));
    let mut bindings = Vec::with_capacity(names.len());
    let mut owners = std::collections::HashMap::new();
    let mut reachable_entries: std::collections::HashMap<(String, String), HashSet<usize>> = std::collections::HashMap::new();
    for (index, name) in names.iter().enumerate() {
      let entry = &snapshot.entries[name];
      for (slot, type_path) in &entry.type_slots {
        if let Some((ns, def)) = type_path.rsplit_once('/')
          && !snapshot.files.get(ns).is_some_and(|file| file.defs.contains_key(def))
        {
          return Err(format!(
            "entries.{name}.type-slots.{slot}: unknown type definition `{type_path}`; load its module and use a full `namespace/definition` path"
          ));
        }
      }
      let mut roots = Vec::new();
      for root in [&entry.init_fn, &entry.reload_fn] {
        if let Some((ns, def)) = root.rsplit_once('/') {
          roots.push((ns.to_owned(), def.to_owned()));
        }
      }
      for definition in crate::call_tree::reachable_definitions(&roots) {
        owners.entry(definition.clone()).or_insert(index);
        reachable_entries.entry(definition).or_default().insert(index);
      }
      bindings.push(entry.type_slots.clone());
    }
    // A project definition may be absent from every entry's call tree while
    // depending on entry-specific code (for example a nominal type alias).
    // Use a context only when all reachable entry-owned dependencies have one
    // common entry. Shared dependencies must not force an arbitrary owner;
    // conflicting or ambiguous evidence keeps the existing default context.
    for ns in project_namespaces {
      let Some(file) = snapshot.files.get(ns) else { continue };
      for def in file.defs.keys() {
        let root = (ns.to_owned(), def.to_owned());
        if owners.contains_key(&root) {
          continue;
        }
        let mut candidates: Option<HashSet<usize>> = None;
        for dependency in crate::call_tree::reachable_definitions(std::slice::from_ref(&root)) {
          if let Some(entries) = reachable_entries.get(&dependency) {
            match &mut candidates {
              Some(current) => current.retain(|index| entries.contains(index)),
              None => candidates = Some(entries.clone()),
            }
          }
        }
        if let Some(entries) = candidates
          && entries.len() == 1
          && let Some(owner) = entries.into_iter().next()
        {
          owners.insert(root, owner);
        }
      }
    }
    let scope = Self(calcit_core::calcit::entry_type_slots());
    // Reject malformed bindings before any definition depends on them.
    for (name, slots) in names.iter().zip(&bindings) {
      calcit_core::calcit::configure_entry_type_slots(slots).map_err(|message| format!("entries.{name}.type-slots: {message}"))?;
    }
    calcit_core::calcit::install_entry_type_slots(scope.0.clone());
    ENTRY_TYPE_SLOT_PLAN.with(|plan| {
      *plan.borrow_mut() = Some(EntryTypeSlotPlan {
        bindings,
        owners,
        current: None,
      })
    });
    Ok(Some(scope))
  }
}

impl Drop for EntryTypeSlotScope {
  fn drop(&mut self) {
    ENTRY_TYPE_SLOT_PLAN.with(|plan| plan.borrow_mut().take());
    calcit_core::calcit::install_entry_type_slots(std::mem::take(&mut self.0));
  }
}

/// Rank used to analyze definitions entry by entry, so a shared dependency is
/// first compiled under the earliest entry that reaches it.
fn definition_entry_rank(namespace: &str, definition: &str) -> usize {
  ENTRY_TYPE_SLOT_PLAN.with(|plan| {
    plan
      .borrow()
      .as_ref()
      .and_then(|plan| plan.owners.get(&(namespace.to_owned(), definition.to_owned())).copied())
      .unwrap_or(0)
  })
}

/// Run a whole-project collector once per entry context and keep each row
/// from the context of its owning entry. Rows keep the collector's order.
fn collect_rows_by_definition_entry<T>(
  mut collect: impl FnMut() -> Result<Vec<T>, String>,
  definition_of: impl Fn(&T) -> (&str, &str),
) -> Result<Vec<T>, String> {
  let entry_count = ENTRY_TYPE_SLOT_PLAN.with(|plan| plan.borrow().as_ref().map(|plan| plan.bindings.len()));
  let Some(entry_count) = entry_count else {
    return collect();
  };
  let mut ranked = Vec::new();
  for owner in 0..entry_count {
    ENTRY_TYPE_SLOT_PLAN.with(|plan| {
      let mut plan = plan.borrow_mut();
      let plan = plan.as_mut().expect("entry plan stays installed while collecting");
      if plan.current != Some(owner) {
        calcit_core::calcit::configure_entry_type_slots(&plan.bindings[owner]).expect("entry type slots were validated");
        plan.current = Some(owner);
      }
    });
    for (position, row) in collect()?.into_iter().enumerate() {
      let (namespace, definition) = definition_of(&row);
      if definition_entry_rank(namespace, definition) == owner {
        ranked.push((position, row));
      }
    }
  }
  ranked.sort_by_key(|(position, _)| *position);
  Ok(ranked.into_iter().map(|(_, row)| row).collect())
}

/// Install the type slots of the entry owning `namespace/definition`.
/// Definitions that no entry reaches use the default entry. No-op outside a
/// whole-project plan. Slots stay installed until another definition switches
/// them, so planners call this at the top of each per-definition step.
pub(super) fn select_definition_entry_context(namespace: &str, definition: &str) {
  ENTRY_TYPE_SLOT_PLAN.with(|plan| {
    let mut plan = plan.borrow_mut();
    if let Some(plan) = plan.as_mut() {
      let owner = plan
        .owners
        .get(&(namespace.to_owned(), definition.to_owned()))
        .copied()
        .unwrap_or(0);
      if plan.current != Some(owner) {
        calcit_core::calcit::configure_entry_type_slots(&plan.bindings[owner]).expect("entry type slots were validated");
        plan.current = Some(owner);
      }
    }
  });
}

/// Run `f` with the type slots of the entry owning `namespace/definition`.
pub(super) fn with_definition_entry_context<T>(namespace: &str, definition: &str, f: impl FnOnce() -> T) -> T {
  select_definition_entry_context(namespace, definition);
  f()
}

fn select_project_definitions(snapshot: &Snapshot, project_namespaces: &HashSet<String>) -> Result<Vec<(String, String)>, String> {
  let mut selected = Vec::new();
  for namespace in project_namespaces {
    let file = snapshot
      .files
      .get(namespace)
      .ok_or_else(|| format!("Project namespace `{namespace}` is missing from the compiled snapshot."))?;
    selected.extend(file.defs.keys().map(|definition| (namespace.clone(), definition.clone())));
  }
  selected.sort();
  if selected.is_empty() {
    Err("Fix scope selected no project definitions; refusing to report an empty plan as success.".to_owned())
  } else {
    Ok(selected)
  }
}

/// Resolve an editable, deterministic definition list from the requested project scope.
fn select_definitions(
  options: &FixCommand,
  snapshot: &Snapshot,
  project_namespaces: &HashSet<String>,
) -> Result<Vec<(String, String)>, String> {
  if let Some(namespace) = options.ns.as_deref()
    && !project_namespaces.contains(namespace)
  {
    return Err(format!("Fix namespace `{namespace}` is not an editable project namespace."));
  }

  let mut selected = Vec::new();
  for namespace in project_namespaces {
    if options.ns.as_deref().is_some_and(|filter| namespace != filter) {
      continue;
    }
    let file = snapshot
      .files
      .get(namespace)
      .ok_or_else(|| format!("Project namespace `{namespace}` is missing from the compiled snapshot."))?;
    for definition in file.defs.keys() {
      if options.definition.as_deref().is_none_or(|filter| definition == filter) {
        selected.push((namespace.clone(), definition.clone()));
      }
    }
  }
  selected.sort();
  if selected.is_empty() {
    return Err("Fix scope selected no definitions; refusing to report an empty plan as success.".to_owned());
  }
  Ok(selected)
}

/// Preprocess selected definitions once and retain compiler evidence used by fix planners.
fn compile_selected_definitions(definitions: &[(String, String)]) -> Result<Vec<LocatedWarning>, String> {
  let warnings = RefCell::new(Vec::new());
  for (namespace, definition) in definitions {
    with_definition_entry_context(namespace, definition, || {
      runner::preprocess::ensure_ns_def_compiled(namespace, definition, &warnings, &CallStackList::default())
    })
    .map_err(|failure| {
        let hint = if failure.msg.starts_with("unknown ns/def in program:") {
          " Check each entry's declared modules with `calcit <snapshot> config modules --entry <entry>`, then add or install the missing dependency."
        } else {
          ""
        };
        format!("Failed to preprocess fix target {namespace}/{definition}: {failure}{hint}")
      })?;
  }
  Ok(warnings.into_inner())
}

/// Preprocess legacy source without strict rejection so fix planning can consume compiler warnings and type evidence.
/// The staged validation subprocess still uses strict mode after applying the planned operations.
fn with_legacy_migration_mode<T>(run: impl FnOnce() -> T) -> T {
  let _guard = crate::StrictTypesGuard::new(false);
  run()
}

fn compile_selected_definitions_for_migration(definitions: &[(String, String)]) -> Result<Vec<LocatedWarning>, String> {
  with_legacy_migration_mode(|| compile_selected_definitions(definitions))
}

/// Serialize the pre-edit warning multiset for semantic-refactor validation.
fn warning_identities(warnings: &[LocatedWarning]) -> Vec<String> {
  let mut identities = warnings
    .iter()
    .map(|warning| serde_json::to_string(&warning.as_json()).expect("warning identity must serialize"))
    .collect::<Vec<_>>();
  identities.sort();
  identities
}

fn format_quoted_nodes(nodes: &[Cirru]) -> Result<String, String> {
  let quoted = nodes
    .iter()
    .map(|node| Cirru::List(vec![Cirru::leaf("quote"), node.clone()]))
    .collect::<Vec<_>>();
  cirru_parser::format(&quoted, true.into()).map_err(|error| format!("Failed to encode attached source rewrite: {error}"))
}

/// `edit schema` only accepts the compact spelling, so a schema operation is
/// written as `quote $ Fn …` / `quote Name` whenever the node has one.
fn format_schema_operation(node: &Cirru) -> Result<String, String> {
  let compact = match calcit_core::snapshot::parse_schema_annotation_for_write(node) {
    Ok(annotation) => match calcit_core::snapshot::schema_annotation_to_storage_edn(annotation.as_ref()) {
      cirru_edn::Edn::Quote(payload) => payload,
      _ => node.clone(),
    },
    Err(_) => node.clone(),
  };
  format_quoted_nodes(std::slice::from_ref(&compact))
}

fn schema_edn_to_source_node(schema: &cirru_edn::Edn) -> Result<Cirru, String> {
  let rendered = cirru_edn::format(schema, true).map_err(|error| format!("Failed to format rewritten schema: {error}"))?;
  let nodes = cirru_parser::parse(&rendered).map_err(|error| format!("Failed to parse rewritten schema source: {error}"))?;
  match nodes.as_slice() {
    [node] => Ok(node.clone()),
    _ => Err(format!("Rewritten schema must render as one source node, got {}.", nodes.len())),
  }
}

fn core_nominal_type_is_unshadowed(snapshot: &Snapshot, namespace: &str, nominal: &str, bindings: &HashSet<String>) -> bool {
  let has_local_definition = snapshot.files.get(namespace).is_some_and(|file| file.defs.contains_key(nominal));
  let has_import = program::PROGRAM_CODE_DATA
    .read()
    .ok()
    .and_then(|data| data.get(namespace).map(|entry| entry.import_map.contains_key(nominal)))
    .unwrap_or(false);
  !bindings.contains(nominal) && !has_local_definition && !has_import
}

/// Whether `name` is defined in, or imported into, the namespace. An unreadable
/// ns form counts as bound so that the caller asks for review.
fn namespace_binds_name(snapshot: &Snapshot, namespace: &str, name: &str) -> bool {
  let Some(file) = snapshot.files.get(namespace) else {
    return true;
  };
  file.defs.contains_key(name)
    || program::extract_import_map(&file.ns.code, namespace).map_or(true, |imports| imports.contains_key(name))
}

/// Read the leaf head of one source list.
fn list_head(node: &Cirru) -> Option<&str> {
  match node {
    Cirru::List(items) => items.first().and_then(leaf_value),
    Cirru::Leaf(_) => None,
  }
}

/// Borrow a source leaf value without accepting nested forms.
fn leaf_value(node: &Cirru) -> Option<&str> {
  match node {
    Cirru::Leaf(value) => Some(value.as_ref()),
    Cirru::List(_) => None,
  }
}

/// Treat common lexical binders conservatively: one matching local name suppresses migration in the whole definition.
fn collect_potential_local_bindings(node: &Cirru, output: &mut HashSet<String>) {
  let Cirru::List(items) = node else {
    return;
  };
  if matches!(items.first().and_then(leaf_value), Some("quote" | "quasiquote")) {
    return;
  }
  match items.first().and_then(leaf_value) {
    Some("defn" | "defmacro") => collect_binding_tree(items.get(2), output),
    Some("fn") => collect_binding_tree(items.get(1), output),
    Some("let" | "loop") => collect_binding_positions(items.get(1), true, output),
    Some("&let" | "doseq" | "if-let" | "when-let") => collect_binding_positions(items.get(1), false, output),
    _ => {}
  }
  for child in items {
    collect_potential_local_bindings(child, output);
  }
}

/// Collect only binding patterns, never leaves from initializer expressions.
fn collect_binding_positions(node: Option<&Cirru>, paired: bool, output: &mut HashSet<String>) {
  let Some(Cirru::List(items)) = node else {
    return;
  };
  if paired {
    for binding in items {
      if let Cirru::List(pair) = binding {
        collect_binding_tree(pair.first(), output);
      }
    }
  } else {
    for binding in items.iter().step_by(2) {
      collect_binding_tree(Some(binding), output);
    }
  }
}

/// Conservatively collect leaves from one supported binding pattern.
fn collect_binding_tree(node: Option<&Cirru>, output: &mut HashSet<String>) {
  match node {
    Some(Cirru::Leaf(value)) if !value.starts_with('&') => {
      output.insert(value.to_string());
    }
    Some(Cirru::List(items)) => {
      for item in items {
        collect_binding_tree(Some(item), output);
      }
    }
    _ => {}
  }
}

/// Deduplicate identical compiler suggestions and fail closed on conflicting replacements.
fn insert_fix_suggestion(
  suggestions: &mut BTreeMap<(String, String, Vec<usize>), FixSuggestion>,
  key: (String, String, Vec<usize>),
  suggestion: FixSuggestion,
) -> Result<(), String> {
  if let Some(existing) = suggestions.get(&key) {
    if existing != &suggestion {
      return Err(format!(
        "Fix suggestions overlap at {}/{} {}; refusing to choose between different replacements.",
        key.0,
        key.1,
        format_path(&key.2)
      ));
    }
  } else {
    suggestions.insert(key, suggestion);
  }
  Ok(())
}

/// Resolve a diagnostic coordinate to the exact source leaf that owns the migration.
fn resolve_fix_target(code: &Cirru, coordinate: &[usize]) -> Option<(Vec<usize>, String)> {
  let node = navigate_to_path(code, coordinate).ok()?;
  match node {
    Cirru::Leaf(value) => Some((coordinate.to_vec(), value.to_string())),
    Cirru::List(items) => match items.first() {
      Some(Cirru::Leaf(value)) => {
        let mut head_path = coordinate.to_vec();
        head_path.push(0);
        Some((head_path, value.to_string()))
      }
      _ => None,
    },
  }
}

/// Look up one definition entry from a loaded snapshot with a consistent missing-entry diagnostic.
fn snapshot_definition_entry<'a>(
  snapshot: &'a Snapshot,
  namespace: &str,
  definition: &str,
  label: &str,
) -> Result<&'a calcit_core::snapshot::CodeEntry, String> {
  snapshot
    .files
    .get(namespace)
    .and_then(|file| file.defs.get(definition))
    .ok_or_else(|| format!("{label} definition `{namespace}/{definition}` is missing from the source snapshot."))
}

/// Encode one Cirru node as the public quoted-AST JSON envelope.
fn quoted_json(node: &Cirru) -> Value {
  serde_json::json!({
    "$type": "quote",
    "value": cirru_to_json_value(node),
  })
}

/// Decode a public quote or splice envelope for a human source preview.
fn fix_source_json_to_cirru(value: &Value) -> Result<Cirru, String> {
  let Value::Object(fields) = value else {
    return Err("expected a source AST object".to_owned());
  };
  if !matches!(fields.get("$type").and_then(Value::as_str), Some("quote" | "splice")) {
    return Err("expected `$type: quote` or `$type: splice` in source preview".to_owned());
  }
  let node = fields
    .get("value")
    .ok_or_else(|| "quoted AST source preview is missing `value`".to_owned())?;
  json_value_to_cirru(node)
}

/// Fingerprint the canonical JSON shape used in machine-readable fix plans.
fn node_fingerprint(node: &Cirru) -> String {
  let mut hasher = Md5::new();
  hasher.update(cirru_to_json_value(node).to_string().as_bytes());
  format!("md5:{}", hex::encode(hasher.finalize()))
}
