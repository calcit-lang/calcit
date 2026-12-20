pub use crate::calcit::type_refs::{
  map_all_type_references, map_schema_references, map_type_references,
  qualify_namespace_type_refs as resolve_namespace_type_refs_for_body,
};
mod broad_type_evidence;
mod checked_call_contract;
mod condition_evidence;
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
mod schema_validation;
mod scope_types;
mod session;
mod source_replay;
mod source_traits;
mod special_forms;
pub mod static_core;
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
  audit_tracing::*, call_lowering::*, constructor_lowering::*, contextual_typing::*, control_flow::*, defn_lowering::*,
  known_call_lowering::*, lexical_scopes::*, macro_expansion::*, method_resolution::*, migration_checks::*, native_macros::*,
  nominal_checks::*, optional_access::*, postfix_lowering::*, schema_validation::*, source_traits::*, special_forms::*,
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
  lift_option_field_payload,
};
pub(super) use self::schema_validation::find_schema_annotation_with;
pub use self::schema_validation::{contains_dynamic_type, typed_rest_spread_call_is_proven};
pub(crate) use self::source_traits::resolve_trait_reference_target;
pub use self::source_traits::{lookup_source_backed_trait_def, resolve_source_trait_instance_type};
pub(super) use self::special_forms::{desugar_compact_type_form, desugar_decoder_type_form};
pub use self::special_forms::{
  preprocess_any_box, preprocess_any_downcast, preprocess_assert_traits, preprocess_assert_type, preprocess_core_let,
  preprocess_decode_map_as, preprocess_defref, preprocess_encode_map_as, preprocess_format_json_as, preprocess_hint_fn,
  preprocess_parse_cirru_edn_as, preprocess_quasiquote, preprocess_quasiquote_internal, preprocess_quote, preprocess_try_parse_json_as,
  preprocess_unsafe_coerce,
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
  GLOBAL_STATE_WARNING, IO_FEATURE_ERROR, IO_FEATURE_WARNING, STATE_FEATURE_ERROR, STATE_FEATURE_WARNING, TRAP_POLICY_ERROR,
  TRAP_POLICY_WARNING, has_effect_tag, start_effect_summaries, tags_to_effect_kinds, take_effect_summaries,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovedDataApiMigration {
  pub replacement: Option<String>,
  pub guidance: String,
}

pub fn removed_data_api_migration(name: &str) -> Option<RemovedDataApiMigration> {
  let replacement = match name {
    "&record:struct" => Some("&struct:definition".to_owned()),
    "&tuple:enum" => Some("&enum:definition".to_owned()),
    "&tuple:enum-has-variant?" => Some("&enum-def:has-variant?".to_owned()),
    "&tuple:enum-variant-arity" => Some("&enum-def:variant-arity".to_owned()),
    "&tuple:validate-enum" => Some("&enum:validate".to_owned()),
    _ if name.starts_with("&record:") => Some(name.replacen("&record:", "&struct:", 1)),
    _ if name.starts_with("&tuple:") => Some(name.replacen("&tuple:", "&enum:", 1)),
    _ => return None,
  };
  let guidance = replacement.clone().unwrap_or_default();
  Some(RemovedDataApiMigration { replacement, guidance })
}

/// Removed core functions with the release that removed them. An unresolved
/// reference keeps the regular unknown-symbol warning and appends the preferred spelling.
fn retired_core_function_migration(name: &str) -> Option<(&'static str, &'static str)> {
  match name {
    ";nil" => Some(("0.48.0", "use `&unit` (for no-value statements) or `Option :none` (for absence)")),
    "either" => Some(("0.48.0", "use `Option<T>` with `.unwrap-or`, `if-let`, or `match`")),
    "non-nil!" => Some(("0.48.0", "use `Option<T>` with `match`, `if-let`, `.unwrap-or`, or `.unwrap`")),
    "keys-non-nil" | "merge-non-nil" | "&merge-non-nil" => Some((
      "0.48.0",
      "store `Option<V>` or omit absent keys instead of treating nil map values as absent",
    )),
    "impl-traits" | "&struct:impl-traits" | "&enum:impl-traits" | "&struct-def:impl-traits" | "&enum-def:impl-traits" => Some((
      "0.48.0",
      "declare static top-level `(:impls …)` + `defimpl`, or use `(Dyn Trait)` (`dyn:box`) for dynamic polymorphism",
    )),
    "%::" => Some((
      "0.48.0",
      "use a closed nominal `defenum` direct constructor (`Enum :variant`, or `calcit fix --rule named-enum-constructor-v1`)",
    )),
    "&methods-of" | "&inspect-methods" => Some((
      "0.62.0",
      "use static trait declarations and `calcit query def` / `calcit query type` at compile time",
    )),
    "data-view" => Some((
      "0.62.0",
      "use `match` on nominal `defenum` / `defunion`, `EdnValue`, `JsonValue`, or `any:downcast` on `Any`",
    )),
    "edn:from-dynamic" | "edn:distinct" | "edn:sort" => Some((
      "0.62.0",
      "parse directly into closed `EdnValue` with `edn:parse` or typed `try-parse-cirru-edn-as`, and use `distinct` / `sort` on typed collections",
    )),
    "tagging-edn" => Some((
      "0.62.0",
      "parse into closed `EdnValue` or decode directly into nominal types with `try-parse-cirru-edn-as` / `try-decode-map-as`",
    )),
    "json-parse" | "try-parse-json" => Some((
      "0.62.0",
      "use `json:parse` (Result<JsonValue, String>) and `try-decode-map-as` / `decode-map-as`",
    )),
    "&try-parse-json" => Some((
      "0.68.0",
      "use `json:parse` (Result<JsonValue, String>) and `try-decode-map-as` / `decode-map-as`",
    )),
    "parse-cirru-edn" | "try-parse-cirru-edn" => Some((
      "0.62.0",
      "use `edn:parse` (Result<EdnValue, String>) or typed `try-parse-cirru-edn-as` / `parse-cirru-edn-as`",
    )),
    "&try-parse-cirru-edn" => Some((
      "0.68.0",
      "use `edn:parse` (Result<EdnValue, String>) or typed `try-parse-cirru-edn-as` / `parse-cirru-edn-as`",
    )),
    "type-of" => Some((
      "0.62.0",
      "use nominal `defenum` / `defunion` `match`, `any:downcast` on `Any`, or `js-value:as-*` in `:js-ffi`",
    )),
    "struct?" => Some((
      "0.62.0",
      "use nominal `match` or `try-struct->map` in `(:open :decode)` FFI boundaries",
    )),
    "turn-tag" => Some((
      "0.62.0",
      "use static `Tag` literals, `to-tag` (String -> Tag), `defenum` variants, or `EdnValue`",
    )),
    "add-watch!" | "remove-watch!" => Some((
      "0.63.0",
      "use explicit pure updater functions, dispatch/update callbacks, and deterministic state projection instead of ref watchers",
    )),
    "defrecord" => Some(("0.63.0", "use `defstruct` instead")),
    "get-in" => Some((
      "0.65.0",
      "use nominal `defstruct` field access (`(:field value)`) or explicit `.get` / `match` chains on `Map<K, V>` / `List<T>`",
    )),
    "assoc-in" => Some((
      "0.65.0",
      "use nominal `defstruct` with `.with` / `try-struct-assoc` or a typed recursive updater using `.assoc` / `.get` on `Map<K, V>`",
    )),
    "update-in" => Some((
      "0.65.0",
      "use nominal `defstruct` with `.with` / `try-struct-assoc` or a typed recursive updater using `.assoc` / `.get` on `Map<K, V>`",
    )),
    "dissoc-in" => Some((
      "0.65.0",
      "use nominal `defstruct` with `Option<T>` fields or a typed recursive updater using `.dissoc` / `.assoc` on `Map<K, V>`",
    )),
    "contains-in?" => Some((
      "0.65.0",
      "use nominal `defstruct` field access or explicit `.get` / `.contains-key?` / `match` chains on `Map<K, V>` / `List<T>`",
    )),
    "pairs-map" => Some((
      "0.65.0",
      "use typed `foldl` + `.assoc` (e.g. `foldl pairs init (fn (acc pair) ...)` with typed `Tuple<K, V>`) or `&list:to-map`",
    )),
    "apply" => Some((
      "0.65.0",
      "pass an explicit `List<T>` parameter or call functions directly with trailing `Option<T>` omission",
    )),
    "nil->option" => Some((
      "0.65.0",
      "construct `Option` with `Some` / `None` directly, or use `js-nullish->option` inside `:features :js-ffi` boundaries",
    )),
    "with-type-slot" => Some((
      "0.65.0",
      "bind type slots at the entry level via `calcit config set-type-slot :slot-name ns/Type` (`:type-slots` in `calcit.cirru`)",
    )),
    "Data" => Some((
      "0.68.0",
      "use closed nominal `defenum` / `defunion`, `EdnValue` (`edn:parse`), `JsonValue` (`json:parse`), `try-decode-map-as`, or `Any` (`any:box` / `any:downcast`)",
    )),
    _ => None,
  }
}

fn retired_js_syntax_proc_message(def: &str) -> Option<String> {
  is_js_syntax_procs(def).then(|| {
    format!(
      "`{def}` is no longer available as a bare symbol or in calcit.core as of 0.62.0; use `calcit.js/{def}` (or run `calcit <snapshot> fix --rule js-ffi-namespace-v1 --apply`)"
    )
  })
}

fn warn_on_retired_core_import(ns: &str, name: &str, source: &Calcit, warnings: &RefCell<Vec<LocatedWarning>>) -> bool {
  if ns != calcit::CORE_NS || program::has_def_code(ns, name) {
    return false;
  }
  let msg = if let Some((version, migration)) = retired_core_function_migration(name) {
    format!("`{name}` was removed from calcit.core in {version}, {migration}")
  } else if let Some(js_msg) = retired_js_syntax_proc_message(name) {
    js_msg
  } else {
    return false;
  };
  let Calcit::Symbol { info, location, .. } = source else {
    return false;
  };
  gen_check_warning_with_location_code(
    format!("[Error] unknown `{name}` in {}/{}; {msg}", info.at_ns, info.at_def),
    "E_REMOVED_CORE_FUNCTION",
    NodeLocation::new(info.at_ns.clone(), info.at_def.clone(), location.clone().unwrap_or_default()),
    warnings,
  );
  true
}

fn warn_on_removed_data_api_call(
  head: &Calcit,
  call_location: Option<NodeLocation>,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  let Calcit::Import(CalcitImport { ns, def, .. }) = head else {
    return;
  };
  if ns.as_ref() != calcit::CORE_NS {
    return;
  }
  let Some(migration) = removed_data_api_migration(def) else {
    return;
  };
  let message = format!(
    "[Error] `{def}` was removed by the struct/enum data-model migration; use `{}`",
    migration.guidance
  );
  if let Some(location) = call_location {
    gen_check_warning_with_location_code(message, "E_REMOVED_DATA_API", location, check_warnings);
  } else {
    gen_check_warning_code(message, "E_REMOVED_DATA_API", file_ns, check_warnings);
  }
}

/// An anonymous struct has a runtime field set but no nominal declaration from
/// which the preprocessor can derive a required field type.
fn is_anonymous_struct_type(type_info: &CalcitTypeAnnotation) -> bool {
  matches!(type_info, CalcitTypeAnnotation::OpenFamily(calcit::OpenTypeFamily::Struct))
}

struct RequiredStructFieldWarningContext<'a> {
  file_ns: &'a str,
  def_name: &'a str,
  location: Option<NodeLocation>,
  call_stack: &'a CallStackList,
}

fn find_calcit_location_matching(value: &Calcit, predicate: fn(&NodeLocation) -> bool) -> Option<NodeLocation> {
  match value {
    Calcit::List(items) => items.iter().find_map(|item| find_calcit_location_matching(item, predicate)),
    Calcit::Recur(items) => items.iter().find_map(|item| find_calcit_location_matching(item, predicate)),
    _ => value.get_location().filter(predicate),
  }
}

/// Find a source coordinate of the current namespace inside an unexpanded
/// receiver. Expanding a literal receiver such as `({} (:k v))` drops symbol
/// locations, so a field access nested in a macro body (e.g. `fn`) would
/// otherwise look generated and hide its diagnostic (#1748).
fn source_location_in_namespace(value: &Calcit, file_ns: &str) -> Option<NodeLocation> {
  match value {
    Calcit::List(items) => items.iter().find_map(|item| source_location_in_namespace(item, file_ns)),
    _ => value
      .get_location()
      .filter(|location| location.ns.as_ref() == file_ns && location.def.as_ref() != GENERATED_DEF),
  }
}

/// `let{} (a b) data` expands each name into `(:a v)` on a generated local
/// when `data` is not a plain symbol, so neither the tag nor the receiver
/// keeps a source coordinate. Those reads are still the user's own field
/// reads; attribute them to the `let{}` call instead of hiding them as
/// macro internals.
fn let_struct_destructure_location(call_stack: &CallStackList) -> Option<NodeLocation> {
  call_stack
    .0
    .iter()
    .find(|frame| matches!(frame.kind, StackKind::Macro) && frame.ns.as_ref() == calcit::CORE_NS && frame.def.as_ref() == "let{}")
    .and_then(|frame| find_calcit_location_matching(&frame.code, |location| location.def.as_ref() != GENERATED_DEF))
}

fn warn_required_struct_field_type(
  field_name: &str,
  receiver: &Calcit,
  receiver_type: Option<&CalcitTypeAnnotation>,
  context: RequiredStructFieldWarningContext<'_>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  let RequiredStructFieldWarningContext {
    file_ns,
    def_name,
    location,
    call_stack,
  } = context;
  // Macros such as `defimpl` and typed `%{}` constructors may
  // create tag-access forms without a source coordinate. Those probes are
  // implementation details, not source-level required Struct reads. Preserve
  // diagnostics whenever either side still carries an attributable location.
  let attributable_location = location
    .as_ref()
    .filter(|location| location.def.as_ref() != GENERATED_DEF)
    .cloned()
    .or_else(|| find_calcit_location_matching(receiver, |location| location.def.as_ref() != GENERATED_DEF))
    .or_else(|| let_struct_destructure_location(call_stack));
  let generated_context = location.as_ref().is_some_and(|location| location.def.as_ref() == GENERATED_DEF)
    || find_calcit_location_matching(receiver, |location| location.def.as_ref() == GENERATED_DEF).is_some()
    || call_stack.0.iter().any(|frame| matches!(frame.kind, StackKind::Macro));
  if attributable_location.is_none() && generated_context {
    return;
  }

  let def_name = match &attributable_location {
    Some(location) if def_name == GENERATED_DEF => location.def.as_ref(),
    _ => def_name,
  };
  let receiver_type_text = receiver_type
    .map(CalcitTypeAnnotation::to_brief_string)
    .unwrap_or_else(|| ":unknown".to_owned());
  let message = format!(
    "[Error] required field access `(:{field_name} value)` needs a statically typed Struct with a declared `:{field_name}` field, but the receiver is `{receiver_type_text}` at {file_ns}/{def_name}. Define the Struct and narrow/unwrap the receiver first; use `(get value :{field_name})` only when absence is intentional and handle the returned Option"
  );
  gen_check_warning_code_at(message, "E_STRUCT_CONTRACT", file_ns, attributable_location, check_warnings);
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

fn store_preprocessed_compiled_output(
  ns: &str,
  def: &str,
  source_code: &Calcit,
  resolved_code: &Calcit,
  stack: &CallStackList,
) -> Result<(), CalcitErr> {
  let schema = program::lookup_def_schema(ns, def);
  let proven_guard = validate_predicate_guard(ns, def, source_code, resolved_code, &schema, stack)?;
  let preprocessed_code = resolved_code.to_owned();
  let codegen_form = resolved_code.to_owned();
  let deps = program::collect_compiled_deps(&codegen_form);
  let type_summary = calcit::CalcitTypeAnnotation::summarize_code(source_code).map(Arc::from);
  let doc: Arc<str> = program::lookup_def_doc(ns, def).map(Arc::from).unwrap_or_else(|| Arc::from(""));
  let doc_ptr = Arc::as_ptr(&doc).cast::<u8>() as usize;
  program::store_compiled_output(
    ns,
    def,
    program::CompiledDefPayload {
      version_id: 0,
      preprocessed_code,
      codegen_form,
      deps,
      type_summary,
      source_code: Some(source_code.to_owned()),
      schema,
      proven_guard,
      synthesized_impl: None,
      doc,
      examples: program::lookup_def_examples(ns, def).unwrap_or_default(),
    },
  );
  COMPILED_DEF_TARGETS
    .write()
    .expect("write compiled def targets")
    .insert((Arc::from(ns), Arc::from(def)), (doc_ptr, program::active_entry_target()));
  Ok(())
}

fn validate_predicate_guard(
  ns: &str,
  def: &str,
  source: &Calcit,
  resolved: &Calcit,
  schema: &CalcitTypeAnnotation,
  stack: &CallStackList,
) -> Result<Option<Arc<CalcitTypeAnnotation>>, CalcitErr> {
  let CalcitTypeAnnotation::Fn(signature) = schema else {
    return Ok(None);
  };
  let Some(target) = &signature.guard else { return Ok(None) };
  let bundled_guard = ns == calcit::CORE_NS && bundled_predicate_guards().get(def) == Some(target);
  if bundled_guard && program::has_bundled_core_source() {
    return Ok(Some(target.clone()));
  }
  let fail = |message: &str| {
    CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!("{ns}/{def}: {message}"),
      stack,
      Some(NodeLocation::new(ns.into(), def.into(), Arc::new(vec![]))),
    )
    .with_code("E_ASSERT_TYPE_UNPROVEN")
  };
  if signature.is_async_invocation()
    || CalcitTypeAnnotation::function_form_marks_async(source)
    || CalcitTypeAnnotation::function_form_marks_async(resolved)
    || !matches!(signature.return_type.as_ref(), CalcitTypeAnnotation::Bool)
    || program::lookup_def_ffi(ns, def).is_some()
  {
    return Err(fail("a predicate guard requires a synchronous Calcit function returning Bool"));
  }
  let Calcit::List(forms) = resolved else {
    return Err(fail("a predicate guard requires a defn body"));
  };
  if !matches!(forms.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) {
    return Err(fail("a predicate guard requires a defn body"));
  }
  let Some(Calcit::List(params)) = forms.get(2) else {
    return Err(fail("a predicate guard requires a first parameter"));
  };
  let Some(Calcit::Local(parameter)) = params.first() else {
    return Err(fail("a predicate guard requires a first parameter"));
  };
  // A copied core can override an unrelated definition. Its intrinsic-only
  // guard remains valid if the resolved body still proves the bundled kind.
  let mut body = forms
    .iter()
    .skip(3)
    .filter(|form| !crate::builtins::syntax::is_function_metadata_hint(form));
  if bundled_guard && proves_core_type_of_guard(body.next(), parameter, target) && body.next().is_none() {
    return Ok(Some(target.clone()));
  }
  let target = resolve_namespace_type_refs_for_body(target.clone(), ns);
  if target.contains_type_var() || !condition_evidence::proves_guard(forms.iter().skip(3), parameter, &target) {
    return Err(fail(
      "the true result does not prove the declared type of the incoming first parameter",
    ));
  }
  Ok(Some(target))
}

fn proves_core_type_of_guard(body: Option<&Calcit>, parameter: &calcit::CalcitLocal, target: &CalcitTypeAnnotation) -> bool {
  let Some(Calcit::List(equality)) = body else { return false };
  if equality.len() != 3 || !matches!(equality.first(), Some(Calcit::Proc(CalcitProc::NativeEquals))) {
    return false;
  }
  let (Some(Calcit::List(type_of)), Some(Calcit::Tag(kind))) = (equality.get(1), equality.get(2)) else {
    return false;
  };
  matches!(kind.ref_str(), "cirru-quote" | "enum-def" | "ref" | "struct-def")
    && type_of.len() == 2
    && matches!(type_of.first(), Some(Calcit::Proc(CalcitProc::TypeOf)))
    && matches!(type_of.get(1), Some(Calcit::Local(local)) if local.idx == parameter.idx)
    && tag_annotation(kind.ref_str()).as_ref() == target
}

/// Prepare only the slot evidence used by this annotation, in its lexical scope.
/// Type relations remain read-only; source compilation happens at annotation
/// consumption sites, before any compiled-program read lock is held.
fn ensure_annotation_slot_representatives(
  declaring_ns: &str,
  annotation: &Arc<CalcitTypeAnnotation>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  let bindings = calcit::entry_type_slots();
  if bindings.is_empty() {
    return Ok(());
  }
  let mut names = HashSet::new();
  let mut pending = vec![(declaring_ns.to_owned(), annotation.clone())];
  let mut visited_aliases = HashSet::new();
  while let Some((ns, schema)) = pending.pop() {
    find_schema_annotation::<()>(&schema, "schema", &mut |candidate, _| {
      match candidate.as_ref() {
        CalcitTypeAnnotation::TypeSlot(name) => {
          names.insert(name.clone());
        }
        CalcitTypeAnnotation::TypeRef(name, args) => {
          if let Some((alias_ns, alias_def)) = program::resolve_type_name_in_ns(&ns, name)
            && visited_aliases.insert((alias_ns.clone(), alias_def.clone()))
          {
            let target_schema = crate::calcit::type_alias_declaration(&format!("{alias_ns}/{alias_def}"))
              .map(|alias| alias.expand(&alias_ns, args))
              .unwrap_or_else(|| program::lookup_def_schema(&alias_ns, &alias_def));
            pending.push((alias_ns.to_string(), target_schema));
          }
        }
        _ => {}
      }
      None
    });
  }
  let mut names: Vec<_> = names.into_iter().collect();
  names.sort();
  for name in names {
    if let Some(binding) = bindings.get(&name)
      && let CalcitTypeAnnotation::TypeRef(path, _) = binding.as_ref()
      && let Some((ns, def)) = path.rsplit_once('/')
      && crate::snapshot::schema_annotation_is_missing(&program::lookup_def_schema(ns, def))
      && binding.resolve_to_enum().is_none()
      && binding.resolve_to_struct().is_none()
    {
      ensure_ns_def_preprocessed(ns, def, check_warnings, call_stack)?;
    }
  }
  Ok(())
}

/// Effect-feature, `:dynamic` policy, and deprecation advisories for one project definition.
fn emit_project_policy_advisories(ns: &str, def: &str, code: &Calcit, resolved_code: &Calcit) {
  for advisory in effect_features::check_definition(ns, def, resolved_code) {
    push_advisory(advisory);
  }
  for advisory in static_core::check_dynamic_boundary_policy(ns, def, code, resolved_code) {
    push_advisory(advisory);
  }
  for advisory in static_core::check_removed_try_error(ns, def, code, resolved_code) {
    push_advisory(advisory);
  }
}

fn ensure_ns_def_preprocessed(
  raw_ns: &str,
  raw_def: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  let ns = raw_ns;
  let def = raw_def;

  if !calcit::is_bundled_core_ns(ns) {
    session::with_session(|s| {
      if let Some(set) = s.audit.visited_defs_trace.borrow_mut().as_mut() {
        set.insert(format!("{ns}/{def}"));
      }
    });
  }

  let _isolated_js_guard = IsolatedJsFfiDefGuard::enter(ns, def);

  // Check references before the compiled cache: host-specific functions must
  // not escape as values into an entry with a different target.
  if program::lookup_def_ffi(ns, def)
    .as_ref()
    .is_some_and(|ffi| crate::snapshot::ffi_metadata_value(ffi, "js").is_some())
  {
    validate_js_ffi_definition_target("embedded JS FFI reference", None, ns, def, call_stack)?;
  }

  if compiled_def_is_reusable(ns, def) {
    // A definition compiled under another entry must report the same policy
    // diagnostics as a cold compile; `push_advisory` keeps repeats once.
    if ns != calcit::CORE_NS
      && should_emit_project_source_lint(ns)
      && let (Some(code), Some(compiled)) = (program::lookup_def_code(ns, def), program::lookup_compiled_def(ns, def))
    {
      emit_project_policy_advisories(ns, def, &code, &compiled.preprocessed_code);
    }
    return Ok(());
  }

  let _trace = PreprocessTrace::enter(ns, def);

  let result = with_preprocess_compile_guard(ns, def, || match program::lookup_def_code(ns, def) {
    Some(code) => {
      ensure_annotation_slot_representatives(ns, &program::lookup_def_schema(ns, def), check_warnings, call_stack)?;
      // Only a computed root operator needs source-shape validation. Ordinary
      // declarations and all nested function bodies retain their existing path.
      if matches!(&code, Calcit::List(items) if matches!(items.first(), Some(Calcit::List(_)))) {
        let location = Some(NodeLocation::new(ns.into(), def.into(), Arc::new(vec![])));
        let source = crate::data::cirru::calcit_to_cirru(&code).map_err(|message| {
          CalcitErr::use_msg_stack_location(CalcitErrKind::Syntax, message, call_stack, location.clone()).with_code("E_SYNTAX")
        })?;
        crate::snapshot::validate_definition_root(&source, &format!("{ns}/{def}")).map_err(|message| {
          CalcitErr::use_msg_stack_location(CalcitErrKind::Syntax, message, call_stack, location).with_code("E_SYNTAX")
        })?;
      }
      let _definition_context = DefinitionContextScope::enter(ns, def, &code);
      let _assignable_locals = AssignableLocalsScope::enter(ns, &code);
      let _definition_replay_scope = source_replay::Scope::pause_definition();
      let next_stack = call_stack.extend(ns, def, StackKind::Fn, &code, &[]);

      // Macro implementations produce source, not the runtime return evidence
      // of their expansion. Audit the expanded source in the caller's scope;
      // do not borrow or demand runtime proofs from compile-time helpers.
      let is_macro =
        matches!(&code, Calcit::List(forms) if matches!(forms.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "defmacro"));
      let audit_this_def = session::with_session(|s| s.audit.require_assertion_proof.get()) && !is_macro && !skips_default_proof(ns);
      let single_pass = audit_this_def && session::with_session(|s| s.audit.single_pass_proof_mode.get());
      let advisories_before = single_pass.then(advisories_len);
      let warnings_before = check_warnings.borrow().len();

      let compile_once = |proof_enabled: bool| -> Result<Calcit, CalcitErr> {
        let mut scope_types = ScopeTypes::new();
        let context_label = format!("{ns}/{def}");
        let lowering_scope = post_lowering::Scope::enter();
        let compile = || {
          builtins::meta::with_compiling_def(ns, def, || {
            calcit::with_type_annotation_warning_context(context_label, || {
              preprocess_expr(&code, &HashSet::new(), &mut scope_types, ns, check_warnings, &next_stack)
            })
          })
        };
        let resolved_code = if proof_enabled {
          compile()?
        } else {
          with_assertion_proof_policy(false, compile)?
        };
        let lowering_evidence = lowering_scope.finish();
        if post_lowering::enabled() {
          // Rechecking must resolve short nominal references in the same namespace
          // as preprocessing, not in the caller that triggered this compilation.
          calcit::with_type_annotation_warning_context(format!("{ns}/{def}"), || {
            post_lowering::validate_definition(ns, def, &resolved_code, &check_warnings.borrow(), &lowering_evidence, &next_stack)
          })?;
        }
        check_top_level_value_schema(ns, def, &code, &resolved_code, &scope_types, &next_stack)?;
        object_safety::reject_non_object_safe_dyn_traits_in_deftype(ns, def, &code, &scope_types, &next_stack)?;
        static_core::validate_definition(ns, def, &code, &resolved_code, &scope_types, &next_stack)?;
        nominal_checks::reject_cyclic_ref_types_in_definition(ns, def, &code, &resolved_code, &scope_types, &next_stack)?;
        nominal_checks::reject_non_hashable_collection_types_in_definition(ns, def, &code, &resolved_code, &next_stack)?;
        static_core::reject_local_nominal_declarations_in_definition(ns, def, &code, &resolved_code, &next_stack)?;
        Ok(resolved_code)
      };

      let (mut resolved_code, def_diverged) = if single_pass {
        let div_guard = CurrentDefDivergenceGuard::enter();
        let code_out = compile_once(true)?;
        let diverged = div_guard.finish();
        (code_out, diverged)
      } else {
        (compile_once(audit_this_def)?, false)
      };

      if def_diverged && check_warnings.borrow().len() == warnings_before {
        // Proof-mode inference diverged from ordinary compilation inside this
        // definition (e.g. `unsafe-coerce` or unannotated/Dynamic callee return
        // recovery). Re-compile only this definition in ordinary mode so
        // ordinary diagnostics are verified and the cached AST matches ordinary
        // compilation; already-compiled callees hit cache in O(1).
        if let Some(since) = advisories_before {
          rollback_body_advisories(since, ns, def);
        }
        resolved_code = compile_once(false)?;
      }
      if ns != calcit::CORE_NS && should_emit_project_source_lint(ns) {
        emit_project_policy_advisories(ns, def, &code, &resolved_code);
      }
      store_preprocessed_compiled_output(ns, def, &code, &resolved_code, &next_stack)?;
      mark_audit_proven(ns, def);

      Ok(())
    }
    None if ns.starts_with('|') || ns.starts_with('"') => Ok(()),
    None => {
      let loc = NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::from(vec![]));
      Err(
        CalcitErr::use_msg_stack_location(
          CalcitErrKind::Var,
          format!("unknown ns/def in program: {ns}/{def}"),
          call_stack,
          Some(loc),
        )
        .with_code("E_UNKNOWN_SYMBOL"),
      )
    }
  });

  let Some(()) = result? else { return Ok(()) };
  Ok(())
}

/// Check independently resolved immutable initializers before publishing their schema.
fn check_top_level_value_schema(
  ns: &str,
  def: &str,
  source: &Calcit,
  resolved: &Calcit,
  scope_types: &ScopeTypes,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  let Calcit::List(forms) = source else { return Ok(()) };
  if !matches!(forms.first(), Some(Calcit::Symbol { sym, .. }) if matches!(sym.as_ref(), "def" | "fn")) {
    return Ok(());
  }
  let declared = program::lookup_def_schema(ns, def);
  let schema_location = NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::new(vec![]));
  // A misspelled name stays a symbolic reference, so it would surface only
  // as a mismatch against the initializer (#2721).
  unknown_type_names::reject_unknown_type_names(
    &format!("{ns}/{def}"),
    "schema",
    &declared,
    ns,
    call_stack,
    Some(schema_location.clone()),
  )?;
  value_type_aliases::reject_value_type_aliases(
    &format!("{ns}/{def}"),
    "schema",
    &declared,
    ns,
    call_stack,
    Some(schema_location.clone()),
  )?;
  trait_type_names::reject_trait_type_names(
    &format!("{ns}/{def}"),
    "schema",
    &declared,
    ns,
    call_stack,
    Some(schema_location.clone()),
  )?;
  object_safety::reject_non_object_safe_dyn_traits(
    &format!("{ns}/{def}"),
    "schema",
    &declared,
    ns,
    Some(scope_types),
    call_stack,
    Some(schema_location.clone()),
  )?;
  let expected = type_inference::definition_value_schema(ns, def, declared);
  // Expand `deftype` / non-constructor aliases so e.g. `deftype MaybeNumber (JsNullish Number)`
  // selects the same nil policy as an inline `JsNullish Number`, while keeping `expected`
  // intact for schema proof diagnostics.
  let nil_policy_expected = CalcitTypeAnnotation::expand_value_type_aliases(&expected);
  if matches!(forms.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "def")
    && !matches!(
      nil_policy_expected.as_ref(),
      CalcitTypeAnnotation::Nil | CalcitTypeAnnotation::Nullable(_)
    )
  {
    let nil_policy = if matches!(nil_policy_expected.as_ref(), CalcitTypeAnnotation::Dynamic) {
      defn_lowering::NilBranchPolicy::AllowNilJoinOnly
    } else {
      defn_lowering::NilBranchPolicy::RejectAll
    };
    defn_lowering::check_value_position_nil_branch(
      resolved,
      "def initializer",
      nil_policy,
      scope_types,
      ns,
      call_stack,
      Some(&schema_location),
    )?;
  }
  let Some(actual) = resolve_type_value(resolved, scope_types) else {
    return Ok(());
  };
  // Preserve the existing migration policy for open evidence; a definite
  // contradiction must never become a consumer's dispatch contract.
  let proof =
    calcit::with_type_annotation_warning_context(format!("{ns}/{def}"), || actual.prove_with_bindings(&expected, &mut HashMap::new()));
  if !matches!(proof, TypeProof::Mismatch) && !type_checking::expression_has_known_mismatch(resolved, &expected, scope_types) {
    return Ok(());
  }
  // A literal is checked against the declared shape, e.g. `[] 1 2` as `Tuple Number Number`.
  if type_checking::expression_is_proven_for(resolved, &expected, scope_types, false) {
    return Ok(());
  }
  let location = forms
    .get(2)
    .and_then(Calcit::get_location)
    .filter(|location| location.ns.as_ref() == ns && location.def.as_ref() == def)
    .unwrap_or_else(|| NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::new(vec![2])));
  // `def Alias &unit` is not a schema-alias declaration: the definition stays
  // an ordinary value that consumers may read, so its initializer must inhabit
  // the schema it publishes. Point placeholder initializers at the valid form.
  let placeholder_hint = if matches!(actual.as_ref(), CalcitTypeAnnotation::Unit) {
    "; a definition referenced as a schema type alias is still a value, so replace the `&unit` placeholder with an initializer of the declared type (for example `defn` with matching parameters for a Fn alias, or `[]` for a List alias)"
  } else {
    ""
  };
  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!(
      "Value `{ns}/{def}` declares type `{}`, but its initializer has type `{}`{placeholder_hint}",
      expected.to_brief_string(),
      actual.to_brief_string()
    ),
    "E_SCHEMA_DEF_MISMATCH",
    call_stack,
    Some(location),
  ))
}

pub fn ensure_ns_def_compiled(
  raw_ns: &str,
  raw_def: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  ensure_ns_def_preprocessed(raw_ns, raw_def, check_warnings, call_stack)
}

fn lookup_callable_ns_def_for_preprocess(
  raw_ns: &str,
  raw_def: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Option<Calcit>, CalcitErr> {
  ensure_ns_def_compiled(raw_ns, raw_def, check_warnings, call_stack)?;
  if let value @ Some(Calcit::Macro { .. } | Calcit::Fn { .. }) =
    program::resolve_compiled_executable_def(raw_ns, raw_def, call_stack).ok().flatten()
  {
    return Ok(value);
  }

  let mut target = (Arc::<str>::from(raw_ns), Arc::<str>::from(raw_def));
  let mut visited = HashSet::new();
  loop {
    if !visited.insert(target.clone()) {
      return Ok(None);
    }
    let (ns, def) = &target;
    // Follow only compiled source references. A declaration or arbitrary lazy
    // expression is not callable evidence, and checking must not execute it.
    let Some(compiled) = program::lookup_compiled_def(ns, def) else {
      return Ok(None);
    };
    let code = match &compiled.preprocessed_code {
      Calcit::Thunk(thunk) => thunk.get_code(),
      code => code,
    };
    let Calcit::Import(import) = code else {
      return Ok(None);
    };
    target = (import.ns.clone(), import.def.clone());
    ensure_ns_def_compiled(&target.0, &target.1, check_warnings, call_stack)?;
    if let value @ Some(Calcit::Fn { .. }) = program::resolve_compiled_executable_def(&target.0, &target.1, call_stack)
      .ok()
      .flatten()
    {
      return Ok(value);
    }
  }
}

pub fn compile_source_def_for_snapshot(
  ns: &str,
  def: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  // A proof audit must revisit source even when ordinary inventory compilation
  // has already warmed this definition's trusted metadata.
  if compiled_def_is_reusable(ns, def) {
    return Ok(());
  }

  ensure_annotation_slot_representatives(ns, &program::lookup_def_schema(ns, def), check_warnings, call_stack)?;
  if compiled_def_is_reusable(ns, def) {
    return Ok(());
  }

  let Some(code) = program::lookup_def_code(ns, def) else {
    let loc = NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::from(vec![]));
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Var,
        format!("unknown ns/def in program: {ns}/{def}"),
        call_stack,
        Some(loc),
      )
      .with_code("E_UNKNOWN_SYMBOL"),
    );
  };

  let _definition_context = DefinitionContextScope::enter(ns, def, &code);
  let _assignable_locals = AssignableLocalsScope::enter(ns, &code);
  let mut scope_types = ScopeTypes::new();
  let context_label = format!("{ns}/{def}");
  let resolved_code = builtins::meta::with_compiling_def(ns, def, || {
    calcit::with_type_annotation_warning_context(context_label, || {
      preprocess_expr(&code, &HashSet::new(), &mut scope_types, ns, check_warnings, call_stack)
    })
  })?;

  check_top_level_value_schema(ns, def, &code, &resolved_code, &scope_types, call_stack)?;
  object_safety::reject_non_object_safe_dyn_traits_in_deftype(ns, def, &code, &scope_types, call_stack)?;
  store_preprocessed_compiled_output(ns, def, &code, &resolved_code, call_stack)?;
  mark_audit_proven(ns, def);

  Ok(())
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

/// The long form `Option :<variant> payload…` that `Some x` / `None` stand for,
/// headed by the core `Option` definition whatever the namespace defines.
fn core_option_shorthand_call(
  variant: &str,
  payload: &[Calcit],
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  ensure_ns_def_compiled(calcit::CORE_NS, "Option", check_warnings, call_stack)?;
  let mut items = vec![
    Calcit::Import(CalcitImport {
      ns: calcit::CORE_NS.into(),
      def: "Option".into(),
      info: Arc::new(ImportInfo::Core { at_ns: file_ns.into() }),
      def_id: Some(program::ensure_def_id(calcit::CORE_NS, "Option").0),
    }),
    Calcit::tag(variant),
  ];
  items.extend(payload.iter().cloned());
  Ok(Calcit::from(items))
}

/// Qualified core primitives resolve to their runtime identity, not the
/// source metadata placeholder. User namespaces never acquire this identity.
fn resolved_core_proc(namespace: &str, definition: &str) -> Option<CalcitProc> {
  (namespace == calcit::CORE_NS).then(|| definition.parse().ok()).flatten()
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
    Calcit::Symbol {
      sym: def, info, location, ..
    } => {
      let resolved = match runner::parse_ns_def(def) {
        Some((ns_alias, def_part)) => {
          if ns_alias.as_ref() == calcit::CORE_NS
            && let Some(err) = removed_surface_syntax_error(
              def_part.as_ref(),
              if info.at_ns.is_empty() { file_ns } else { info.at_ns.as_ref() },
              expr,
              call_stack,
            )
          {
            Err(err)
          } else if &*ns_alias == "js" {
            let js_loc = location
              .as_ref()
              .map(|coord| NodeLocation::new(info.at_ns.to_owned(), info.at_def.to_owned(), coord.to_owned()));
            static_core::check_resolved_reference(
              &Calcit::RawCode(RawCodeType::Js, def_part.clone()),
              &info.at_ns,
              file_ns,
              &info.at_def,
              js_loc.clone(),
              call_stack,
            )?;
            require_js_ffi_feature(
              &format!("raw JavaScript global `js/{def_part}`"),
              js_loc,
              &info.at_ns,
              &info.at_def,
              check_warnings,
              call_stack,
            )?;
            Ok(Calcit::RawCode(RawCodeType::Js, def_part))
          } else if ns_alias.as_ref() == crate::ffi_boundary::JS_FFI_NS {
            if is_js_syntax_procs(&def_part) {
              let js_loc = location
                .as_ref()
                .map(|coord| NodeLocation::new(info.at_ns.to_owned(), info.at_def.to_owned(), coord.to_owned()));
              static_core::check_js_syntax_proc(&def_part, file_ns, &info.at_def, js_loc.clone(), call_stack)?;
              let non_js_target = matches!(
                program::active_entry_target(),
                Some(crate::snapshot::SnapshotTarget::Native | crate::snapshot::SnapshotTarget::Wasm)
              );
              if !non_js_target || file_ns == calcit::CORE_NS {
                require_js_ffi_feature(
                  &format!("JavaScript syntax `calcit.js/{def_part}`"),
                  js_loc,
                  &info.at_ns,
                  &info.at_def,
                  check_warnings,
                  call_stack,
                )?;
                Ok(Calcit::Symbol {
                  sym: def_part,
                  info: info.to_owned(),
                  location: location.to_owned(),
                })
              } else {
                Err(
                  CalcitErr::use_msg_stack_location(
                    CalcitErrKind::Var,
                    format!("JavaScript FFI helper `calcit.js/{def_part}` is only available on JS targets (`:browser` / `:node`)"),
                    call_stack,
                    expr.get_location(),
                  )
                  .with_code("E_TARGET_MISMATCH"),
                )
              }
            } else {
              Err(
                CalcitErr::use_msg_stack_location(
                  CalcitErrKind::Var,
                  format!("unknown JS FFI helper `{def}` in namespace `calcit.js`"),
                  call_stack,
                  expr.get_location(),
                )
                .with_code("E_UNKNOWN_SYMBOL"),
              )
            }
          } else if is_registered_proc(def) {
            // registered proc with namespace-qualified name (e.g. "calcit.cli/list-ns")
            // must precede has_def_code: calcit.cli/* also exist in core as metadata stubs
            Ok(Calcit::Registered(def.to_owned()))
          } else if let Some(target_ns) = program::lookup_ns_target_in_import(&info.at_ns, &ns_alias) {
            if target_ns.as_ref() == crate::ffi_boundary::JS_FFI_NS {
              if is_js_syntax_procs(&def_part) {
                let js_loc = location
                  .as_ref()
                  .map(|coord| NodeLocation::new(info.at_ns.to_owned(), info.at_def.to_owned(), coord.to_owned()));
                static_core::check_js_syntax_proc(&def_part, file_ns, &info.at_def, js_loc.clone(), call_stack)?;
                let non_js_target = matches!(
                  program::active_entry_target(),
                  Some(crate::snapshot::SnapshotTarget::Native | crate::snapshot::SnapshotTarget::Wasm)
                );
                if !non_js_target || file_ns == calcit::CORE_NS {
                  require_js_ffi_feature(
                    &format!("JavaScript syntax `calcit.js/{def_part}`"),
                    js_loc,
                    &info.at_ns,
                    &info.at_def,
                    check_warnings,
                    call_stack,
                  )?;
                  return Ok(Calcit::Symbol {
                    sym: def_part,
                    info: info.to_owned(),
                    location: location.to_owned(),
                  });
                }
                return Err(
                  CalcitErr::use_msg_stack_location(
                    CalcitErrKind::Var,
                    format!("JavaScript FFI helper `calcit.js/{def_part}` is only available on JS targets (`:browser` / `:node`)"),
                    call_stack,
                    expr.get_location(),
                  )
                  .with_code("E_TARGET_MISMATCH"),
                );
              }
              return Err(
                CalcitErr::use_msg_stack_location(
                  CalcitErrKind::Var,
                  format!("unknown JS FFI helper `{def}` in namespace `calcit.js`"),
                  call_stack,
                  expr.get_location(),
                )
                .with_code("E_UNKNOWN_SYMBOL"),
              );
            }
            if target_ns.as_ref() == calcit::CORE_NS
              && let Some(err) = removed_surface_syntax_error(
                def_part.as_ref(),
                if info.at_ns.is_empty() { file_ns } else { info.at_ns.as_ref() },
                expr,
                call_stack,
              )
            {
              return Err(err);
            }
            if target_ns.as_ref() == calcit::CORE_NS && static_core::static_core_mode() && is_js_syntax_procs(&def_part) {
              let js_loc = location
                .as_ref()
                .map(|coord| NodeLocation::new(info.at_ns.to_owned(), info.at_def.to_owned(), coord.to_owned()));
              static_core::check_js_syntax_proc(&def_part, file_ns, &info.at_def, js_loc, call_stack)?;
            }
            if warn_on_retired_core_import(&target_ns, &def_part, expr, check_warnings) {
              return Ok(expr.clone());
            }
            if let Some(proc) = resolved_core_proc(&target_ns, &def_part) {
              Ok(Calcit::Proc(proc))
            } else {
              // make sure the target is preprocessed
              ensure_ns_def_compiled(&target_ns, &def_part, check_warnings, call_stack)?;

              let form = Calcit::Import(CalcitImport {
                ns: target_ns.to_owned(),
                def: def_part.to_owned(),
                info: Arc::new(ImportInfo::NsAs {
                  alias: ns_alias.to_owned(),
                  at_def: info.at_def.to_owned(),
                  at_ns: ns_alias,
                }),
                def_id: Some(program::ensure_def_id(&target_ns, &def_part).0),
              });
              Ok(retain_resolved_source_usage(form, expr, call_stack))
            }
          } else if program::has_def_code(&ns_alias, &def_part) {
            // refer to namespace/def directly for some usages
            if let Some(proc) = resolved_core_proc(&ns_alias, &def_part) {
              Ok(Calcit::Proc(proc))
            } else {
              // make sure the target is preprocessed
              ensure_ns_def_compiled(&ns_alias, &def_part, check_warnings, call_stack)?;

              let form = Calcit::Import(CalcitImport {
                ns: ns_alias.to_owned(),
                def: def_part.to_owned(),
                info: Arc::new(ImportInfo::NsReferDef {
                  at_ns: info.at_ns.to_owned(),
                  at_def: info.at_def.to_owned(),
                }),
                def_id: Some(program::ensure_def_id(&ns_alias, &def_part).0),
              });

              Ok(retain_resolved_source_usage(form, expr, call_stack))
            }
          } else if ns_alias.as_ref() == calcit::CORE_NS
            && static_core::static_core_mode()
            && !is_core_or_replay_ns(file_ns)
            && is_js_syntax_procs(&def_part)
          {
            let js_loc = location
              .as_ref()
              .map(|coord| NodeLocation::new(info.at_ns.to_owned(), info.at_def.to_owned(), coord.to_owned()));
            static_core::check_js_syntax_proc(&def_part, file_ns, &info.at_def, js_loc, call_stack)?;
            Ok(expr.to_owned())
          } else if warn_on_retired_core_import(&ns_alias, &def_part, expr, check_warnings) {
            Ok(expr.clone())
          } else {
            Err(
              CalcitErr::use_msg_stack_location(
                CalcitErrKind::Var,
                format!("unknown ns target: {def}"),
                call_stack,
                expr.get_location(),
              )
              .with_code("E_UNKNOWN_SYMBOL"),
            )
          }
        }
        None => {
          let def_ns = &info.at_ns;
          let at_def = &info.at_def;
          // println!("def {} - {} {} {}", def, def_ns, file_ns, at_def);
          // `todo!` is a compiler-known completion marker, not a normal
          // callable binding. Keep it recognizable even when a local happens
          // to use the same name, so scaffold completion checks stay sound.
          if def.as_ref() == "todo!" {
            Ok(Calcit::Proc(CalcitProc::Todo))
          } else if def.as_ref() == "unreachable!" {
            Ok(Calcit::Proc(CalcitProc::Unreachable))
          } else if scope_defs.contains(def) {
            let type_info = scope_types.get(def).cloned().unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone());
            Ok(Calcit::Local(CalcitLocal {
              idx: CalcitLocal::track_sym(def),
              sym: def.to_owned(),
              info: Arc::new(CalcitSymbolInfo {
                at_ns: def_ns.to_owned(),
                at_def: at_def.to_owned(),
              }),
              location: location.to_owned(),
              type_info,
            }))
          } else if def.as_ref() == "None" && program::has_def_code(calcit::CORE_NS, "None") {
            // `None` is the shorthand of `Option :none` (#2652). Lower it to the
            // long form so expected-type inference treats both the same.
            let call = core_option_shorthand_call("none", &[], file_ns, check_warnings, call_stack)?;
            preprocess_expr(&call, scope_defs, scope_types, file_ns, check_warnings, call_stack)
          } else if CalcitSyntax::is_valid(def) {
            Ok(Calcit::Syntax(
              def.parse().map_err(|e: ParseError| {
                CalcitErr::use_msg_stack_location(
                  CalcitErrKind::Syntax,
                  def.to_string() + " " + &e.to_string(),
                  call_stack,
                  expr.get_location(),
                )
                .with_code("E_SYNTAX")
              })?,
              def_ns.to_owned(),
            ))
          } else if *def == info.at_def {
            // call function from same file
            // println!("same file: {}/{} at {}/{}", def_ns, def, file_ns, at_def);

            // make sure the target is preprocessed
            ensure_ns_def_compiled(def_ns, def, check_warnings, call_stack)?;

            let form = Calcit::Import(CalcitImport {
              ns: def_ns.to_owned(),
              def: def.to_owned(),
              info: Arc::new(ImportInfo::SameFile {
                at_def: info.at_def.to_owned(),
              }),
              def_id: Some(program::ensure_def_id(def_ns, def).0),
            });
            Ok(retain_resolved_source_usage(form, expr, call_stack))
          } else if let Some(p) = CalcitProc::parse_source_proc(def) {
            warn_on_invalid_builtin_import(
              p,
              def_ns,
              || NodeLocation::new(def_ns.to_owned(), at_def.to_owned(), location.to_owned().unwrap_or_default()),
              check_warnings,
            );
            Ok(Calcit::Proc(p))
          } else if program::has_def_code(calcit::CORE_NS, def) {
            // println!("find in core def: {}", def);

            // make sure the target is preprocessed
            ensure_ns_def_compiled(calcit::CORE_NS, def, check_warnings, call_stack)?;

            let form = Calcit::Import(CalcitImport {
              ns: calcit::CORE_NS.into(),
              def: def.to_owned(),
              info: Arc::new(ImportInfo::Core { at_ns: file_ns.into() }),
              def_id: Some(program::ensure_def_id(calcit::CORE_NS, def).0),
            });
            Ok(retain_resolved_source_usage(form, expr, call_stack))
          } else if program::has_def_code(def_ns, def) {
            // same file
            // println!("again same file: {}/{} at {}/{}", def_ns, def, file_ns, at_def);

            // make sure the target is preprocessed
            ensure_ns_def_compiled(def_ns, def, check_warnings, call_stack)?;

            let form = Calcit::Import(CalcitImport {
              ns: def_ns.to_owned(),
              def: def.to_owned(),
              info: Arc::new(if &**def_ns == file_ns {
                ImportInfo::SameFile {
                  at_def: info.at_def.to_owned(),
                }
              } else {
                ImportInfo::NsReferDef {
                  at_ns: file_ns.into(),
                  at_def: at_def.to_owned(),
                }
              }),
              def_id: Some(program::ensure_def_id(def_ns, def).0),
            });
            Ok(retain_resolved_source_usage(form, expr, call_stack))
          } else if is_registered_proc(def) {
            Ok(Calcit::Registered(def.to_owned()))
          } else {
            match program::lookup_def_target_in_import(def_ns, def) {
              // referred to another namespace/def
              Some(target_ns) => {
                if target_ns.as_ref() == calcit::CORE_NS
                  && let Some(err) = removed_surface_syntax_error(
                    def.as_ref(),
                    if def_ns.is_empty() { file_ns } else { def_ns.as_ref() },
                    expr,
                    call_stack,
                  )
                {
                  return Err(err);
                }
                if warn_on_retired_core_import(&target_ns, def, expr, check_warnings) {
                  return Ok(expr.clone());
                }
                // effect
                // TODO js syntax to handle in future

                // make sure the target is preprocessed
                ensure_ns_def_compiled(&target_ns, def, check_warnings, call_stack)?;

                let form = Calcit::Import(CalcitImport {
                  ns: target_ns.to_owned(),
                  def: def.to_owned(),
                  info: Arc::new(ImportInfo::NsReferDef {
                    at_ns: def_ns.to_owned(),
                    at_def: at_def.to_owned(),
                  }),
                  def_id: Some(program::ensure_def_id(&target_ns, def).0),
                });
                Ok(retain_resolved_source_usage(form, expr, call_stack))
              }
              None if static_core::static_core_mode() && is_js_syntax_procs(def) => {
                let js_loc = location
                  .as_ref()
                  .map(|coord| NodeLocation::new(def_ns.to_owned(), at_def.to_owned(), coord.to_owned()));
                static_core::check_js_syntax_proc(def, file_ns, at_def, js_loc.clone(), call_stack)?;
                require_js_ffi_feature(
                  &format!("JavaScript syntax `{def}`"),
                  js_loc,
                  def_ns,
                  at_def,
                  check_warnings,
                  call_stack,
                )?;
                Ok(expr.to_owned())
              }
              None => {
                let from_default = program::lookup_default_target_in_import(def_ns, def);
                if let Some(target_ns) = from_default {
                  Ok(retain_resolved_source_usage(
                    Calcit::Import(CalcitImport {
                      ns: target_ns,
                      def: Arc::from("default"),
                      info: Arc::new(ImportInfo::JsDefault {
                        alias: def.to_owned(),
                        at_ns: file_ns.into(),
                        at_def: at_def.to_owned(),
                      }),
                      def_id: None,
                    }),
                    expr,
                    call_stack,
                  ))
                } else {
                  let mut names: Vec<Arc<str>> = Vec::with_capacity(scope_defs.len());
                  for def in scope_defs {
                    names.push(def.to_owned());
                  }
                  names.sort_unstable();
                  let node_location = NodeLocation::new(def_ns.to_owned(), at_def.to_owned(), location.to_owned().unwrap_or_default());
                  if let Some(err) = removed_surface_syntax_error(
                    def.as_ref(),
                    if def_ns.is_empty() { file_ns } else { def_ns.as_ref() },
                    expr,
                    call_stack,
                  ) {
                    return Err(err);
                  } else if let Some(migration) = removed_data_api_migration(def) {
                    gen_check_warning_with_location_code(
                      format!(
                        "[Error] `{def}` was removed by the struct/enum data-model migration; use `{}`",
                        migration.guidance
                      ),
                      "E_REMOVED_DATA_API",
                      node_location,
                      check_warnings,
                    );
                  } else {
                    let mut code = "E_UNKNOWN_SYMBOL";
                    let mut message = format!("[Error] unknown `{def}` in {def_ns}/{at_def}, locals {{{}}}", names.join(" "));
                    if let Some((version, migration)) = retired_core_function_migration(def) {
                      message.push_str(&format!("; `{def}` was removed from calcit.core in {version}, {migration}"));
                      code = "E_REMOVED_CORE_FUNCTION";
                    } else if let Some(js_msg) = retired_js_syntax_proc_message(def) {
                      message.push_str(&format!("; {js_msg}"));
                      code = "E_REMOVED_CORE_FUNCTION";
                    }
                    gen_check_warning_with_location_code(message, code, node_location, check_warnings);
                  }
                  Ok(expr.to_owned())
                }
              }
            }
          }
        }
      }?;
      let symbol_location = location
        .as_ref()
        .map(|coord| NodeLocation::new(info.at_ns.to_owned(), info.at_def.to_owned(), coord.to_owned()));
      static_core::check_resolved_reference(&resolved, &info.at_ns, file_ns, &info.at_def, symbol_location.clone(), call_stack)?;
      js_ffi::require_js_string_boundary_for_resolved_reference(
        &resolved,
        symbol_location,
        file_ns,
        &info.at_def,
        check_warnings,
        call_stack,
      )?;
      Ok(resolved)
    }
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

fn current_compiling_def_name(file_ns: &str) -> Arc<str> {
  builtins::meta::CURRENT_COMPILING_DEF.with(|current| {
    current
      .borrow()
      .as_deref()
      .and_then(runner::parse_ns_def)
      .filter(|(ns, _)| ns.as_ref() == file_ns)
      .map(|(_, def)| def)
      .unwrap_or_else(|| Arc::from(GENERATED_DEF))
  })
}

fn removed_surface_syntax_error(name: &str, source_ns: &str, expr: &Calcit, call_stack: &CallStackList) -> Option<CalcitErr> {
  match name {
    "tag-match" => Some(removed_tag_match_error(expr, call_stack)),
    "eval" => Some(removed_runtime_eval_error(expr, call_stack)),
    calcit::LEGACY_HINT_FN_SYNTAX_NAME => Some(removed_hint_fn_error(source_ns, expr, call_stack)),
    _ => None,
  }
}

/// True when `source_ns` belongs to a loaded dependency module rather than the
/// current project's own namespaces (or `calcit.core`).
fn is_dependency_module_namespace(source_ns: &str) -> bool {
  !should_emit_project_source_lint(source_ns) && source_ns != calcit::CORE_NS
}

fn removed_hint_fn_error(source_ns: &str, expr: &Calcit, call_stack: &CallStackList) -> CalcitErr {
  let msg = if is_dependency_module_namespace(source_ns) {
    format!(
      "`hint-fn` was retired in 0.69.0; this definition comes from a dependency module (`{source_ns}`); run `caps` or update `deps.cirru` to refresh `.calcit/modules`"
    )
  } else {
    "`hint-fn` was retired in 0.69.0; migrate to `fn-type` (e.g. `fn-type $ Fn …` or `fn-type Async`), or run `calcit edit format` to rewrite the Snapshot".to_owned()
  };
  CalcitErr::use_msg_stack_location_with_code(CalcitErrKind::Syntax, msg, "E_REMOVED_SYNTAX", call_stack, expr.get_location())
}

fn removed_tag_match_error(expr: &Calcit, call_stack: &CallStackList) -> CalcitErr {
  CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Syntax,
    "`tag-match` was removed from the Calcit 0.14.16 surface; use native `match`. For existing source, run Calcit 0.14.15 `calcit fix --rule tag-match-to-match-v1` before upgrading to 0.14.16 or later",
    "E_REMOVED_SYNTAX",
    call_stack,
    expr.get_location(),
  )
}

fn removed_runtime_eval_error(expr: &Calcit, call_stack: &CallStackList) -> CalcitErr {
  CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Syntax,
    "runtime `(eval ...)` syntax was removed in 0.68.0 to align Native with compiled JS/WASM/WASI backends; move code generation to compile-time `defmacro`, or use the `calcit eval` CLI subcommand for one-off snippets",
    "E_REMOVED_SYNTAX",
    call_stack,
    expr.get_location(),
  )
}

/// A spread consumes one runtime List, independently of the callable's arity
/// or element contract. Reject contradictory evidence before any backend lowers it.
fn reject_known_non_list_spreads(
  args: &CalcitList,
  scope_types: &ScopeTypes,
  call_stack: &CallStackList,
  call_location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  let expected = CalcitTypeAnnotation::List(calcit::DYNAMIC_TYPE.clone());
  let mut arguments = args.iter();
  while let Some(marker) = arguments.next() {
    if !matches!(marker, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) {
      continue;
    }
    let arg = arguments
      .next()
      .filter(|argument| !matches!(argument, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
      .ok_or_else(|| {
        CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Arity,
          "spread operand must be a List: expected a List after `&`, got no operand; pass a List containing the arguments intended for this call",
          "E_FN_ARG_TYPE_MISMATCH",
          call_stack,
          marker.get_location().or_else(|| call_location.clone()),
        )
      })?;
    if let Some(actual) = resolve_type_value(arg, scope_types)
      && actual.prove_with_bindings(&expected, &mut HashMap::new()).is_mismatch()
    {
      let hint = if matches!(actual.as_ref(), CalcitTypeAnnotation::Set(_)) {
        "convert the Set explicitly with `.to-list` before spreading"
      } else {
        "pass a List containing the arguments intended for this call"
      };
      return Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        format!(
          "spread operand must be a List: expected `{}`, got `{}`; {hint}",
          expected.to_brief_string(),
          actual.to_brief_string(),
        ),
        "E_FN_ARG_TYPE_MISMATCH",
        call_stack,
        arg.get_location().or_else(|| call_location.clone()),
      ));
    }
  }
  Ok(())
}

fn reject_pending_async_arguments(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  let is_js_await = matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if matches!(ns.as_ref(), calcit::CORE_NS | crate::ffi_boundary::JS_FFI_NS) && def.as_ref() == "js-await")
    || matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "js-await");
  if is_js_await {
    return Ok(());
  }
  if resolve_type_value(head, scope_types).as_deref().is_some_and(is_pending_async_value) {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!("async invocation result is used without `js-await` as the receiver of `{head}`; await it first"),
      "E_ASYNC_INVOCATION_REQUIRES_AWAIT",
      call_stack,
      head.get_location(),
    ));
  }
  for (index, arg) in args.iter().enumerate() {
    if resolve_type_value(arg, scope_types).as_deref().is_some_and(is_pending_async_value) {
      return Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        format!(
          "async invocation result is used without `js-await` at argument {}; await it before passing it to `{head}`",
          index + 1
        ),
        "E_ASYNC_INVOCATION_REQUIRES_AWAIT",
        call_stack,
        arg.get_location().or_else(|| head.get_location()),
      ));
    }
  }
  Ok(())
}

#[cfg(test)]
mod tests;
