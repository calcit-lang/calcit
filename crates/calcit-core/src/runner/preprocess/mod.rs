pub use crate::calcit::type_refs::{
  map_all_type_references, map_schema_references, map_type_references,
  qualify_namespace_type_refs as resolve_namespace_type_refs_for_body,
};
mod broad_type_evidence;
mod call_guards;
mod checked_call_contract;
mod condition_evidence;
mod definition_compilation;
mod effect_features;
mod explicit_open;
mod intrinsic_rules;
mod js_ffi;
pub(crate) mod macro_purity;
mod object_safety;
pub use object_safety::check_trait_object_safe;
mod audit_tracing;
mod call_lowering;
mod constructor_lowering;
mod contextual_typing;
mod control_flow;
mod defn_lowering;
mod known_call_lowering;
mod lexical_scopes;
mod macro_expansion;
mod method_resolution;
mod migration_checks;
mod native_macros;
mod nominal_checks;
mod optional_access;
mod post_lowering;
mod postfix_lowering;
mod proof_provenance;
mod recur_tail;
mod recursive_inputs;
mod redundant_hint;
mod retired_apis;
mod schema_validation;
mod scope_types;
mod session;
mod source_replay;
mod source_traits;
mod special_forms;
pub mod static_core;
mod struct_field_diagnostics;
mod symbol_resolution;
mod tail_context;
mod trait_type_names;
mod type_checking;
mod type_inference;
mod type_rewriting;
mod union_types;
mod unknown_type_names;
mod value_type_aliases;

#[allow(unused_imports)]
use self::{
  audit_tracing::*, call_guards::*, call_lowering::*, constructor_lowering::*, contextual_typing::*, control_flow::*,
  definition_compilation::*, defn_lowering::*, known_call_lowering::*, lexical_scopes::*, macro_expansion::*, method_resolution::*,
  migration_checks::*, native_macros::*, nominal_checks::*, optional_access::*, postfix_lowering::*, retired_apis::*,
  schema_validation::*, source_traits::*, special_forms::*, struct_field_diagnostics::*, symbol_resolution::*,
};

pub use self::audit_tracing::{
  CompiledProgramCheckpointGuard, DefaultProofPassOutcome, IsolatedJsFfiScopeConfig, ResolvedSourceUsage, SourceExpressionEvidence,
  check_with_default_proof, default_proof_enabled, drop_macro_owned_proof_warnings, dynamic_method_report_context,
  is_blocking_advisory, is_deny_migration_warnings_enabled, is_project_namespace, is_strict_types_enabled, project_namespaces,
  push_advisory, run_default_proof_pass, set_default_proof_audit, set_deny_migration_warnings, set_project_namespaces,
  set_strict_types, set_verbose_preprocess, split_blocking_advisories, take_advisories, trace_definition_source_expressions,
  trace_definition_source_usages, trace_snapshot_source_expressions, trace_source_expressions, trace_source_usages,
  unique_source_expression_at_path, verbose_preprocess, with_assertion_proof, with_default_proof, with_isolated_js_ffi_scope,
  with_proof_error_collection, with_restored_compiled_program, with_visited_defs_trace,
};
pub use self::control_flow::preprocess_each_items;
pub(super) use self::control_flow::static_type_predicate_truth;
pub use self::definition_compilation::{compile_source_def_for_snapshot, ensure_ns_def_compiled};
pub use self::defn_lowering::preprocess_defn;
pub use self::macro_expansion::{MacroExpansionInspection, expand_cirru_macros_in_ns};
pub use self::method_resolution::{
  StaticMethodContract, StaticMethodDescriptor, core_function_accepts_receiver, static_method_contract, static_method_contracts,
  static_method_descriptors,
};
pub use self::method_resolution::{
  find_trait_field_type, resolve_runtime_method_callable, resolve_static_trait_callable, static_implemented_traits,
  type_statically_implements_trait,
};
pub use self::nominal_checks::{PerceusRefSafeModeGuard, perceus_ref_safe_mode};
pub(crate) use self::nominal_checks::{
  check_enum_construction, gen_check_warning_code, gen_check_warning_code_at, gen_check_warning_code_at_with_types,
  gen_check_warning_code_at_with_types_and_hint, lift_option_field_payload,
};
pub use self::retired_apis::{RemovedDataApiMigration, removed_data_api_migration};
pub(super) use self::schema_validation::find_schema_annotation_with;
pub use self::schema_validation::{contains_dynamic_type, typed_rest_spread_call_is_proven};
pub(crate) use self::source_traits::resolve_trait_reference_target;
pub use self::source_traits::{lookup_source_backed_trait_def, resolve_source_trait_instance_type};
pub(super) use self::special_forms::{desugar_compact_type_form, desugar_decoder_type_form};
pub use self::special_forms::{
  preprocess_any_box, preprocess_any_downcast, preprocess_assert_traits, preprocess_assert_type, preprocess_core_let,
  preprocess_decode_map_as, preprocess_defref, preprocess_encode_map_as, preprocess_format_cirru_edn_as, preprocess_format_json_as,
  preprocess_hint_fn, preprocess_parse_cirru_edn_as, preprocess_quasiquote, preprocess_quasiquote_internal, preprocess_quote,
  preprocess_try_parse_json_as, preprocess_unsafe_coerce,
};

pub use intrinsic_rules::intrinsic_rule_summary;
pub use redundant_hint::{RedundantHintSite, clear_redundant_hint_sites, redundant_hint_sites};
pub use static_core::{
  ApiLayer, DYNAMIC_BOUNDARY_ERROR, DYNAMIC_BOUNDARY_WARNING, DYNAMIC_POLICY, REMOVED_TRY_ERROR, STATIC_CORE_BOUNDARY_ERROR,
  StaticCoreModeGuard, classify_code_entry, classify_special_builtin, set_static_core_mode, static_core_mode,
};

pub use broad_type_evidence::push_broad_type_advisory;
#[cfg(test)]
pub(crate) use effect_features::proc_effect;
pub use effect_features::{
  AMBIENT_IO_POLICY_ERROR, AMBIENT_IO_POLICY_WARNING, DBG_IN_ENTRY_ERROR, DBG_IN_ENTRY_WARNING, EffectSummary, GLOBAL_STATE_ERROR,
  GLOBAL_STATE_WARNING, IO_FEATURE_ERROR, IO_FEATURE_WARNING, LocalFnTypeEffectSummary, STATE_FEATURE_ERROR, STATE_FEATURE_WARNING,
  TRAP_POLICY_ERROR, TRAP_POLICY_WARNING, has_effect_tag, start_effect_summaries, tags_to_effect_kinds, take_effect_summaries,
};
use js_ffi::*;
pub(crate) use js_ffi::{is_host_value_type, trait_is_external_object};
pub use recur_tail::non_tail_recur_forms;

use crate::{
  builtins::{self, is_proc_name, is_registered_proc},
  calcit::{
    self, Calcit, CalcitArgLabel, CalcitCallKind, CalcitErr, CalcitErrKind, CalcitFn, CalcitFnArgs, CalcitFnTypeAnnotation, CalcitImpl,
    CalcitImport, CalcitList, CalcitLocal, CalcitMacro, CalcitNumberBinaryOp, CalcitProc, CalcitScope, CalcitSymbolInfo, CalcitSyntax,
    CalcitTrait, CalcitTraitMemberKind, CalcitTypeAnnotation, GENERATED_DEF, ImportInfo, LocatedWarning, MacroExpansionType,
    MacroSignature, MacroSyntaxType, NodeLocation, ParamShape, ParamShapeToken, RawCodeType, SchemaKind, brief_type_of_value,
    register_type_slot, validate_definition_schema_shape,
  },
  call_stack::{CallStackList, StackKind, find_macro_location_in_def, find_preferred_macro_location},
  ffi_boundary::is_js_syntax_procs,
  program, runner,
};

use crate::calcit::type_annotation::{TypeBoundaryReason, TypeProof};
use checked_call_contract::{
  CheckedCallLowering, checked_call_contract_arity, instantiate_fn_case_expected_types,
  reject_strict_unsupported_fold_collection_receiver, resolve_bound_type_slot_chain, resolve_checked_call_contract, select_fn_case,
};
use type_checking::{
  CallTypeCheckInfo, check_core_fn_arg_types, check_function_return_type, check_local_fn_call_arg_types, check_proc_arg_types,
  check_recur_arg_types, check_reset_arg_types, check_user_fn_arg_types, detect_return_type_hint_from_processed_body,
};
pub use type_inference::expression_definitely_diverges;
#[cfg(test)]
use type_inference::infer_struct_value_annotation;
use type_inference::{
  extract_literal_list_items, infer_struct_field_type, infer_type_from_expr, is_pending_async_value, resolve_enum_payload_type,
  resolve_enum_value, resolve_program_value_for_preprocess, resolve_struct_field_type_by_index, resolve_struct_value,
  resolve_type_value,
};
pub use type_inference::{
  fixed_call_arguments_are_proven, infer_compiled_definition_implementation_type, infer_static_definition_type,
  infer_static_type_from_expr, resolve_core_nominal_instance_type, special_js_intrinsic_signature,
};
use type_rewriting::{
  build_enum_ref_node, build_struct_ref_node, coerce_tag_literal, try_rewrite_enum_args_to_named_enums,
  try_rewrite_local_fn_enum_args_to_named_enums, try_rewrite_loose_struct_args_to_structs, try_rewrite_map_args_to_structs,
};

use cirru_parser::Cirru;
use std::borrow::Cow;
use std::cell::Cell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
#[cfg(not(test))]
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::{cell::RefCell, vec};

use cirru_edn::EdnTag;
use finger_vec::FingerVec;
use strum::ParseError;

pub(crate) use scope_types::ScopeTypes;

pub(crate) fn tag_annotation(name: &str) -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::from_tag_name(name))
}

/// Extract type information from a Calcit definition
/// Functions and procs are converted into `CalcitTypeAnnotation::Function` to retain argument/return hints
/// Other values fall back to their concrete annotation.
pub struct PreprocessContext<'a> {
  scope_defs: &'a HashSet<Arc<str>>,
  scope_types: &'a mut ScopeTypes,
  file_ns: &'a str,
  check_warnings: &'a RefCell<Vec<LocatedWarning>>,
  call_stack: &'a CallStackList,
  call_location: Option<NodeLocation>,
}

impl<'a> PreprocessContext<'a> {
  fn new(
    scope_defs: &'a HashSet<Arc<str>>,
    scope_types: &'a mut ScopeTypes,
    file_ns: &'a str,
    check_warnings: &'a RefCell<Vec<LocatedWarning>>,
    call_stack: &'a CallStackList,
  ) -> Self {
    Self {
      scope_defs,
      scope_types,
      file_ns,
      check_warnings,
      call_stack,
      call_location: None,
    }
  }
}

pub fn preprocess_expr(
  expr: &Calcit,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &mut ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let _depth = tail_context::DepthGuard::enter();
  if let Calcit::Symbol { sym, .. } = expr
    && has_deferred_let_lambda(sym, scope_types)
  {
    let context = tail_context::take_for_current()
      .and_then(|expected| expected.annotation.resolve_to_fn())
      .map(|signature| callback_parameter_context(signature, false, &[]));
    resolve_deferred_let_lambda(sym, scope_types, context, file_ns, check_warnings, call_stack)?;
  }
  // Tags and collection literals are rewritten by the type their position
  // expects. The work lives in a separate frame: this function recurses once
  // per nesting level and must stay small.
  if matches!(expr, Calcit::Tag(_) | Calcit::List(_))
    && tail_context::current_offer_is(|_| true)
    && let Some(processed) = preprocess_expected_form(expr, scope_defs, scope_types, file_ns, check_warnings, call_stack)?
  {
    return Ok(processed);
  }
  let _host_sink_frame = HostSinkFrame::enter(expr, scope_defs);
  note_local_assignment(expr);
  // the native stack guard targets runtime recursion; preprocessing and macro expansion are exempt
  let processed = if matches!(expr, Calcit::List(_)) && proof_error_recovery_active() {
    preprocess_expr_recovering_proof(expr, scope_defs, scope_types, file_ns, check_warnings, call_stack)
  } else {
    runner::with_stack_guard_suspended(|| preprocess_expr_unguarded(expr, scope_defs, scope_types, file_ns, check_warnings, call_stack))
  }?;
  if let Calcit::Proc(proc) = &processed
    && let Some(signature) = proc.get_type_signature()
    && let CalcitTypeAnnotation::TypeRef(name, _) = signature.return_type.as_ref()
    && let Some(definition) = name.strip_prefix("calcit.core/")
  {
    // Nominal primitive results need their source definition even when callers
    // only pass them onward. Derive this dependency from the shared contract.
    ensure_ns_def_compiled(calcit::CORE_NS, definition, check_warnings, call_stack)?;
  }
  if has_assignable_refinements(scope_types) && !condition_evidence::preserves_locals(&processed, scope_types) {
    invalidate_assignable_refinements(scope_types);
  }
  if matches!(expr, Calcit::Symbol { .. }) {
    record_generic_source_local(&processed, scope_types);
  }
  Ok(processed)
}

/// Audit one form; on failure, retry it under ordinary checking from the same
/// state. Success there marks the failure as proof-only: record it and keep the
/// ordinary result so the enclosing forms continue to be audited.
fn preprocess_expr_recovering_proof(
  expr: &Calcit,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &mut ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let scope_before = scope_types.clone();
  let (expressions_before, usages_before) = session::with_session(|s| {
    (
      s.audit
        .source_expression_trace
        .borrow()
        .as_ref()
        .map(|trace| trace.expressions.len()),
      s.audit.resolved_source_usage_trace.borrow().as_ref().map(Vec::len),
    )
  });
  let gensym_before = builtins::meta::current_gensym_index(file_ns);
  let audit_error = match runner::with_stack_guard_suspended(|| {
    preprocess_expr_unguarded(expr, scope_defs, scope_types, file_ns, check_warnings, call_stack)
  }) {
    Ok(processed) => return Ok(processed),
    Err(error) => error,
  };
  if !proof_error_recovery_active() {
    return Err(audit_error);
  }
  // Discard partial evidence of the failed audit; the retry records its own.
  *scope_types = scope_before;
  builtins::meta::set_gensym_index(file_ns, gensym_before);
  if let Some(len) = expressions_before {
    session::with_session(|s| {
      if let Some(trace) = s.audit.source_expression_trace.borrow_mut().as_mut() {
        trace.expressions.truncate(len);
      }
    });
  }
  if let Some(len) = usages_before {
    session::with_session(|s| {
      if let Some(trace) = s.audit.resolved_source_usage_trace.borrow_mut().as_mut() {
        trace.truncate(len);
      }
    });
  }
  // Keep the audit's warnings; ordinary warnings for the same form would only repeat them.
  let warnings_before = check_warnings.borrow().len();
  let ordinary = with_assertion_proof_policy(false, || {
    runner::with_stack_guard_suspended(|| preprocess_expr_unguarded(expr, scope_defs, scope_types, file_ns, check_warnings, call_stack))
  });
  check_warnings.borrow_mut().truncate(warnings_before);
  session::with_session(|s| {
    let mut collector = s.audit.proof_error_collector.borrow_mut();
    let collector = collector.as_mut().expect("recovery requires an active collector");
    match ordinary {
      Ok(processed) => {
        collector.errors.push(audit_error);
        Ok(processed)
      }
      Err(_) => {
        collector.hard_failure = true;
        Err(audit_error)
      }
    }
  })
}

fn preprocess_expr_unguarded(
  expr: &Calcit,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &mut ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  // println!("preprocessing @{} {}", file_ns, expr);
  match expr {
    Calcit::Symbol { .. } => preprocess_symbol(expr, scope_defs, scope_types, file_ns, check_warnings, call_stack),
    Calcit::List(xs) => {
      if xs.is_empty() {
        Ok(expr.to_owned())
      } else {
        // `Some x` is the shorthand of `Option :some x` (#2652). The lowered
        // call is still recorded below at the location of the original `(Some x)`.
        let processed = if xs.len() == 2
          && matches!(&xs[0], Calcit::Symbol { sym, .. } if sym.as_ref() == "Some")
          && !scope_defs.contains("Some")
          && program::has_def_code(calcit::CORE_NS, "Some")
        {
          let call = core_option_shorthand_call("some", &[xs[1].clone()], file_ns, check_warnings, call_stack)?;
          // The lowered constructor stands in the shorthand's position.
          let _tail = tail_context::TailScope::forward();
          preprocess_expr(&call, scope_defs, scope_types, file_ns, check_warnings, call_stack)?
        } else {
          into_executable_call(preprocess_list_call(
            xs,
            scope_defs,
            scope_types,
            file_ns,
            check_warnings,
            call_stack,
          )?)
        };
        let source_location = session::with_session(|s| {
          let trace = s.audit.source_expression_trace.borrow();
          let trace = trace.as_ref()?;
          trace.reader_locations.get(&(Arc::as_ptr(xs) as usize)).cloned().or_else(|| {
            matches!(xs.first(), Some(Calcit::Symbol { .. } | Calcit::Import { .. } | Calcit::Method(..)))
              .then(|| derive_list_call_expr_location(xs))
              .flatten()
          })
        });
        if let Some(location) = source_location {
          let inferred_type = resolve_type_value(&processed, scope_types);
          session::with_session(|s| {
            if let Some(trace) = s.audit.source_expression_trace.borrow_mut().as_mut() {
              trace.expressions.push(SourceExpressionEvidence {
                location,
                processed: processed.clone(),
                generic_capability: inferred_type
                  .as_ref()
                  .and_then(|annotation| scope_types.generic_capability(annotation))
                  .cloned(),
                inferred_type,
              });
            }
          });
        }
        Ok(processed)
      }
    }
    Calcit::Nil => {
      if !is_core_or_replay_ns(file_ns) && !current_function_allows_nil_literal() {
        let current_def = current_compiling_def_name(file_ns);
        let location = find_preferred_macro_location(call_stack)
          .or_else(|| Some(NodeLocation::new(file_ns.into(), current_def.clone(), Arc::new(vec![]))));
        return Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Type,
          format!(
            "bare `nil` literal is forbidden in `{file_ns}/{current_def}` (0.64.0); use `None` (`Option :none`) for absence, `&unit` (`Unit`) for no return value, or declare `:features :js-ffi` / `(:open :host)` at an explicit JS/host boundary"
          ),
          crate::snapshot::NIL_LITERAL_FORBIDDEN_ERROR,
          call_stack,
          location,
        ));
      }
      Ok(expr.to_owned())
    }
    Calcit::Number(..)
    | Calcit::Str(..)
    | Calcit::Unit
    | Calcit::Bool(..)
    | Calcit::Tag(..)
    | Calcit::CirruQuote(..)
    | Calcit::StructDef(..)
    | Calcit::EnumDef(..)
    | Calcit::Struct(..)
    | Calcit::Local(..) => Ok(expr.to_owned()),
    Calcit::Method(..) => Ok(expr.to_owned()),
    Calcit::Proc(proc) => {
      // The reader already turns source builtin names into Proc values. They
      // have no retained token coordinate, so report the owning definition.
      let current_def = current_compiling_def_name(file_ns);
      let location = || NodeLocation::new(file_ns.into(), current_def.clone(), Arc::new(vec![]));
      warn_on_invalid_builtin_import(*proc, file_ns, location, check_warnings);
      static_core::check_proc_reference(*proc, file_ns, &current_def, expr.get_location(), call_stack)?;
      js_ffi::require_js_string_boundary_for_resolved_reference(
        expr,
        expr.get_location(),
        file_ns,
        &current_def,
        check_warnings,
        call_stack,
      )?;
      Ok(expr.to_owned())
    }
    Calcit::Syntax(..) => Ok(expr.to_owned()),
    Calcit::Import(CalcitImport { .. }) => {
      let current_def = current_compiling_def_name(file_ns);
      static_core::check_resolved_reference(expr, file_ns, file_ns, &current_def, expr.get_location(), call_stack)?;
      js_ffi::require_js_string_boundary_for_resolved_reference(
        expr,
        expr.get_location(),
        file_ns,
        &current_def,
        check_warnings,
        call_stack,
      )?;
      Ok(expr.to_owned())
    }
    _ => {
      eprintln!("unknown expr: {expr}");
      gen_check_warning_code(
        format!("[Error] unexpected data during preprocess: {expr:?}"),
        "E_PREPROCESS",
        file_ns,
        check_warnings,
      );
      Ok(expr.to_owned())
    }
  }
}

#[cfg(test)]
mod tests;
