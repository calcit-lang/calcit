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
mod call_lowering;
mod control_flow;
mod defn_lowering;
mod method_resolution;
mod migration_checks;
mod native_macros;
mod nominal_checks;
mod post_lowering;
mod proof_provenance;
mod recur_tail;
mod recursive_inputs;
mod redundant_hint;
mod schema_validation;
mod scope_types;
mod source_replay;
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
  call_lowering::*, control_flow::*, defn_lowering::*, method_resolution::*, migration_checks::*, native_macros::*, nominal_checks::*,
  schema_validation::*, special_forms::*,
};

pub use self::control_flow::preprocess_each_items;
pub(super) use self::control_flow::static_type_predicate_truth;
pub(super) use self::defn_lowering::is_nil_bridge_head;
pub use self::defn_lowering::preprocess_defn;
pub use self::method_resolution::{
  StaticMethodContract, StaticMethodDescriptor, core_function_accepts_receiver, static_method_contract, static_method_contracts,
  static_method_descriptors,
};
pub use self::method_resolution::{
  find_trait_field_type, resolve_runtime_method_callable, resolve_static_trait_callable, type_statically_implements_trait,
};
pub use self::nominal_checks::{PerceusRefSafeModeGuard, perceus_ref_safe_mode};
pub(crate) use self::nominal_checks::{
  check_enum_construction, gen_check_warning_code, gen_check_warning_code_at, gen_check_warning_code_at_with_types,
  lift_option_field_payload,
};
pub(super) use self::schema_validation::find_schema_annotation_with;
pub use self::schema_validation::{contains_dynamic_type, typed_rest_spread_call_is_proven};
pub(super) use self::special_forms::{desugar_compact_type_form, desugar_decoder_type_form};
pub use self::special_forms::{
  preprocess_any_box, preprocess_any_downcast, preprocess_assert_traits, preprocess_assert_type, preprocess_core_let,
  preprocess_decode_map_as, preprocess_defref, preprocess_encode_map_as, preprocess_hint_fn, preprocess_parse_cirru_edn_as,
  preprocess_quasiquote, preprocess_quasiquote_internal, preprocess_quote, preprocess_unsafe_coerce,
};

pub use intrinsic_rules::intrinsic_rule_summary;
pub use redundant_hint::{RedundantHintSite, clear_redundant_hint_sites, redundant_hint_sites};
pub use static_core::{
  ApiLayer, DYNAMIC_BOUNDARY_ERROR, DYNAMIC_BOUNDARY_WARNING, DYNAMIC_POLICY, REMOVED_TRY_ERROR, STATIC_CORE_BOUNDARY_ERROR,
  StaticCoreModeGuard, classify_code_entry, classify_special_builtin, set_static_core_mode, static_core_mode,
};

use crate::calcit::NullableOrigin;
pub use broad_type_evidence::push_broad_type_advisory;
#[cfg(test)]
pub(crate) use effect_features::proc_effect;
pub use effect_features::{
  DBG_IN_ENTRY_ERROR, DBG_IN_ENTRY_WARNING, EffectSummary, IO_FEATURE_ERROR, IO_FEATURE_WARNING, STATE_FEATURE_ERROR,
  STATE_FEATURE_WARNING, has_effect_tag, start_effect_summaries, tags_to_effect_kinds, take_effect_summaries,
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
    pop_type_slot_override, push_type_slot_override, register_type_slot, validate_definition_schema_shape,
  },
  call_stack::{CallStackList, StackKind, find_macro_location_in_def, find_preferred_macro_location},
  codegen,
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
use type_inference::{
  extract_literal_list_items, infer_struct_field_type, infer_struct_value_annotation, infer_type_from_expr, is_pending_async_value,
  resolve_enum_payload_type, resolve_enum_value, resolve_program_value_for_preprocess, resolve_struct_field_type_by_index,
  resolve_struct_value, resolve_type_value,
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

/// Keep proven member inputs distinct from incomplete inference (e.g. pair slots).
/// Travels on the one expected-type offer (`tail_context::Expected.callback`),
/// so only the function expression written in the offered position reads it.
#[derive(Clone)]
struct ExpectedFunctionContext {
  signature: Arc<CalcitFnTypeAnnotation>,
  member_inputs: bool,
  immediate: bool,
  /// Output binders declared by the callee or synthesized by its checked call
  /// contract. Their ownership distinguishes unresolved result slots from
  /// captured lexical variables with the same source spelling.
  callee_owned_generics: Arc<[Arc<str>]>,
  /// What the caller's own expected type says this callback returns, when
  /// the signature still leaves the result to inference (#2733). It types
  /// forms written in the callback's return position and is never a
  /// constraint or evidence for the callee's variables.
  offered_return: Option<Arc<CalcitTypeAnnotation>>,
  check_return: bool,
}

type ExpectedArgumentContext<'a> = (&'a Arc<CalcitTypeAnnotation>, bool, &'a [Arc<str>]);

/// Offers a callback contract to the function expression preprocessed next by
/// the current handler, and hides any other pending offer meanwhile (#2733).
fn offer_callback(context: Option<ExpectedFunctionContext>) -> tail_context::TailScope {
  tail_context::TailScope::offer(context.map(|context| tail_context::Expected {
    annotation: Arc::new(CalcitTypeAnnotation::Fn(context.signature.clone())),
    position: "function in a typed position".into(),
    location: None,
    callback: Some(Arc::new(context)),
  }))
}

/// Compile an owned definition with its own input contract and no caller permissions.
/// Share this lexical scope between ordinary compilation and source-proof replay.
struct DefinitionContextScope {
  _generated: OutsideGeneratedSpecialization,
  _tail: tail_context::TailScope,
  _features: FunctionFeaturesScope,
  _open_reason: FunctionOpenReasonScope,
  _host_nullish: HostNullishReturnScope,
}

fn is_top_level_fn_expression(source: &Calcit) -> bool {
  let Calcit::List(forms) = source else { return false };
  match forms.first() {
    Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "fn" => true,
    Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "def" => {
      matches!(forms.get(2), Some(Calcit::List(inner)) if matches!(inner.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "fn"))
    }
    _ => false,
  }
}

impl DefinitionContextScope {
  fn enter(ns: &str, def: &str, source: &Calcit) -> Self {
    let context = if is_top_level_fn_expression(source)
      && let CalcitTypeAnnotation::Fn(signature) = program::lookup_def_schema(ns, def).as_ref()
    {
      Some(ExpectedFunctionContext {
        signature: signature.clone(),
        member_inputs: false,
        immediate: false,
        callee_owned_generics: Arc::from([]),
        offered_return: None,
        check_return: false,
      })
    } else {
      None
    };
    Self {
      _generated: OutsideGeneratedSpecialization::enter(),
      _tail: offer_callback(context),
      _features: FunctionFeaturesScope {
        previous: CURRENT_FN_FEATURES.with(|cell| cell.replace(None)),
      },
      _open_reason: FunctionOpenReasonScope {
        previous: CURRENT_FN_OPEN_REASON.with(|cell| cell.replace(None)),
      },
      _host_nullish: HostNullishReturnScope::enter(HashSet::new()),
    }
  }
}

/// A callee supplies contextual types, never lexical permissions or async syntax.
fn callback_parameter_context(
  signature: Arc<CalcitFnTypeAnnotation>,
  member_inputs: bool,
  callee_owned_generics: &[Arc<str>],
) -> ExpectedFunctionContext {
  let signature = if signature.features.is_empty() {
    signature
  } else {
    let mut context = signature.as_ref().clone();
    context.features = Arc::new(HashSet::new());
    Arc::new(context)
  };
  ExpectedFunctionContext {
    signature,
    member_inputs,
    immediate: false,
    callee_owned_generics: Arc::from(callee_owned_generics),
    offered_return: None,
    check_return: false,
  }
}

/// Resolve only a source function constructor, before its body needs context.
/// A shadowed `fn` must not acquire the core constructor's callable meaning.
fn resolve_callback_constructor(
  expr: &Calcit,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &mut ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  if let Calcit::List(items) = expr
    && let Some(head @ Calcit::Symbol { sym, .. }) = items.first()
    && matches!(sym.as_ref(), "fn" | "defn")
  {
    let resolved = preprocess_expr(head, scope_defs, scope_types, file_ns, check_warnings, call_stack)?;
    if matches!(resolved, Calcit::Syntax(CalcitSyntax::Defn, _))
      || matches!(&resolved, Calcit::Import(import) if import.ns.as_ref() == calcit::CORE_NS && import.def.as_ref() == "fn")
    {
      let mut values = vec![resolved];
      values.extend(items.iter().skip(1).cloned());
      return Ok(Calcit::from(values));
    }
  }
  Ok(expr.clone())
}

/// Carry collection member contexts into literal callbacks before evidence erasure.
fn preprocess_argument_with_context(
  expr: &Calcit,
  context: Option<ExpectedArgumentContext<'_>>,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &mut ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  preprocess_argument_with_offered_return(
    expr,
    context,
    None,
    None,
    scope_defs,
    scope_types,
    file_ns,
    check_warnings,
    call_stack,
  )
}

fn finish_contextual_literal(
  processed: Vec<Calcit>,
  expr: &Calcit,
  constructor: CalcitProc,
  scope_types: &ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let arg_list = CalcitList::from(&processed[1..]);
  reject_pending_async_arguments(&processed[0], &arg_list, scope_types, call_stack)?;
  let proc_call_location = preferred_source_call_location(expr.get_location(), call_stack);
  let proc_call_def = proc_call_location
    .as_ref()
    .map(|loc| loc.def.clone())
    .or_else(|| call_stack.0.first().map(|f| f.def.clone()))
    .unwrap_or_else(|| Arc::from("??"));
  check_proc_arg_types(
    &constructor,
    &arg_list,
    scope_types,
    file_ns,
    &proc_call_def,
    proc_call_location,
    check_warnings,
  );
  Ok(Calcit::from(processed))
}

/// `preprocess_argument_with_context` for a callback argument whose result
/// the caller's expected type already names (see `offered_return`).
#[allow(clippy::too_many_arguments)]
fn preprocess_argument_with_offered_return(
  expr: &Calcit,
  context: Option<ExpectedArgumentContext<'_>>,
  offered_return: Option<Arc<CalcitTypeAnnotation>>,
  direct_tag_position: Option<(Cow<'static, str>, Option<NodeLocation>)>,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &mut ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let expected = context.map(|(annotation, _, _)| annotation);
  let member_inputs = context.is_some_and(|(_, member_inputs, _)| member_inputs);
  let callee_owned_generics = context.map(|(_, _, binders)| binders).unwrap_or_default();
  let literal_type = expected.and_then(|annotation| contextual_literal_type(expr, annotation));
  if let Some(CalcitTypeAnnotation::Map(key, value)) = literal_type.as_deref()
    && let Calcit::List(items) = expr
    && let Some(head) = items.first()
  {
    let processed_head = preprocess_expr(head, scope_defs, scope_types, file_ns, check_warnings, call_stack)?;
    if matches!(processed_head, Calcit::Proc(CalcitProc::NativeMap)) {
      let mut processed = vec![processed_head];
      for (index, item) in items.iter().skip(1).enumerate() {
        processed.push(preprocess_literal_member(
          item,
          Some((if index % 2 == 0 { key } else { value }, member_inputs, callee_owned_generics)),
          scope_defs,
          scope_types,
          file_ns,
          check_warnings,
          call_stack,
        )?);
      }
      return finish_contextual_literal(
        processed,
        expr,
        CalcitProc::NativeMap,
        scope_types,
        file_ns,
        check_warnings,
        call_stack,
      );
    }
  }
  // A `[]` literal with one item per slot takes each Tuple slot type by position.
  if let Some(CalcitTypeAnnotation::Tuple(slots)) = literal_type.as_deref()
    && let Calcit::List(items) = expr
    && let Some(head) = items.first()
  {
    let processed_head = preprocess_expr(head, scope_defs, scope_types, file_ns, check_warnings, call_stack)?;
    if matches!(processed_head, Calcit::Proc(CalcitProc::List)) {
      let mut processed = vec![processed_head];
      for (item, slot) in items.iter().skip(1).zip(slots.iter()) {
        processed.push(preprocess_literal_member(
          item,
          Some((slot, member_inputs, callee_owned_generics)),
          scope_defs,
          scope_types,
          file_ns,
          check_warnings,
          call_stack,
        )?);
      }
      return finish_contextual_literal(processed, expr, CalcitProc::List, scope_types, file_ns, check_warnings, call_stack);
    }
  }
  let member = match literal_type.as_deref() {
    Some(CalcitTypeAnnotation::List(member)) => Some((CalcitProc::List, member)),
    Some(CalcitTypeAnnotation::Set(member)) => Some((CalcitProc::Set, member)),
    _ => None,
  };
  if let Some((constructor, member)) = member
    && let Calcit::List(items) = expr
    && let Some(head) = items.first()
  {
    let processed_head = preprocess_expr(head, scope_defs, scope_types, file_ns, check_warnings, call_stack)?;
    if matches!(processed_head, Calcit::Proc(proc) if proc == constructor) {
      let mut processed = vec![processed_head];
      for item in items.iter().skip(1) {
        processed.push(preprocess_literal_member(
          item,
          Some((member, member_inputs, callee_owned_generics)),
          scope_defs,
          scope_types,
          file_ns,
          check_warnings,
          call_stack,
        )?);
      }
      return finish_contextual_literal(processed, expr, constructor, scope_types, file_ns, check_warnings, call_stack);
    }
  }
  if let Calcit::Symbol { sym, .. } = expr
    && has_deferred_let_lambda(sym, scope_types)
    && let Some(signature) = expected.and_then(|annotation| annotation.resolve_to_fn())
  {
    let context = callback_parameter_context(signature, member_inputs, callee_owned_generics);
    resolve_deferred_let_lambda(sym, scope_types, Some(context), file_ns, check_warnings, call_stack)?;
  }
  // An `Option (Fn …)` slot also takes a plain lambda (wrapped later by the
  // Option field lifting) or `Some $ fn …`; both see the payload contract (D4).
  let option_payload = expected.and_then(|annotation| annotation.option_payload());
  let callback = expected
    .and_then(|annotation| annotation.resolve_to_fn())
    .or_else(|| option_payload.as_ref().and_then(|payload| payload.resolve_to_nonoptional_fn()))
    .map(|signature| {
      Arc::new(ExpectedFunctionContext {
        offered_return,
        ..callback_parameter_context(signature, member_inputs, callee_owned_generics)
      })
    });
  // Nested forms inherit the offer. Some call sites choose the exact tag slot
  // only after preprocessing, while literal members already know their slot.
  let offers_direct_tag = direct_tag_position.is_some();
  let (position, location) = direct_tag_position.unwrap_or((Cow::Borrowed("value in a typed position"), None));
  let _expected = tail_context::TailScope::offer(
    expected
      .filter(|_| literal_type.is_none() && (offers_direct_tag || !matches!(expr, Calcit::Tag(_))))
      .map(|annotation| tail_context::Expected {
        annotation: annotation.clone(),
        position,
        location,
        callback,
      }),
  );
  preprocess_expr(expr, scope_defs, scope_types, file_ns, check_warnings, call_stack)
}

/// Forms typed by the position they are written in (#2733): a bare tag where
/// an enum is expected, and a collection literal whose members take the
/// expected member type. Returns `None` when the form is typed bottom-up.
#[inline(never)]
fn preprocess_expected_form(
  expr: &Calcit,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &mut ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Option<Calcit>, CalcitErr> {
  // A bare tag where an enum is expected names its zero-payload variant (#2733).
  if let Calcit::Tag(_) = expr
    && tail_context::current_offer_is(|annotation| !annotation.contains_type_var())
    && let Some(expected) = tail_context::take_for_current()
  {
    let def_name = call_stack
      .0
      .first()
      .map(|frame| frame.def.clone())
      .unwrap_or_else(|| Arc::from("?"));
    if let Some(rewritten) = coerce_tag_literal(
      expr,
      &expected.annotation,
      &expected.position,
      (file_ns, &def_name),
      call_stack,
      expected.location,
    )? {
      return Ok(Some(rewritten));
    }
  }
  // A collection literal hands the expected member type to its items (#2733).
  if tail_context::current_offer_is(|annotation| !annotation.contains_type_var() && contextual_literal_type(expr, annotation).is_some())
    && let Some(expected) = tail_context::take_for_current()
  {
    let processed = preprocess_argument_with_context(
      expr,
      Some((&expected.annotation, false, &[])),
      scope_defs,
      scope_types,
      file_ns,
      check_warnings,
      call_stack,
    )?;
    return Ok(Some(processed));
  }
  Ok(None)
}

/// The type the call being preprocessed is expected to produce, when it is
/// definite enough to read the callee's result variables from (#2733).
fn offered_call_result() -> Option<Arc<CalcitTypeAnnotation>> {
  tail_context::peek_for_current()
    .map(|expected| expected.annotation)
    .filter(|offered| contextual_generic_typing_enabled() && !offered.contains_type_var() && !contains_dynamic_type(offered.as_ref()))
}

/// Match a callee's result pattern against the offered call result. The
/// variables this fixes are a reading of the context only: arguments still
/// have to prove them on their own.
fn offered_result_bindings(
  offered: Option<&Arc<CalcitTypeAnnotation>>,
  pattern: &Arc<CalcitTypeAnnotation>,
) -> Option<HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>> {
  let offered = offered?;
  if !pattern.contains_type_var() {
    return None;
  }
  let mut bindings = HashMap::new();
  offered
    .prove_with_bindings(pattern.as_ref(), &mut bindings)
    .is_proven()
    .then_some(bindings)
}

/// The result a callback parameter is expected to produce once the offered
/// call result fixes the variable its contract leaves open.
fn offered_callback_return(
  bindings: Option<&HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>>,
  expected: Option<&Arc<CalcitTypeAnnotation>>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let bindings = bindings?;
  let signature = expected?.resolve_to_nonoptional_fn()?;
  signature
    .return_type
    .contains_type_var()
    .then(|| signature.return_type.substitute_type_vars(bindings))
    .filter(|result| !result.contains_type_var())
}

/// A generic value parameter filled in from the offered call result.
fn offered_value_slot(
  bindings: Option<&HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>>,
  expected: Option<&Arc<CalcitTypeAnnotation>>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let bindings = bindings?;
  let slot = match expected?.as_ref() {
    CalcitTypeAnnotation::Variadic(item) => item,
    _ => expected?,
  };
  (slot.contains_type_var() && slot.resolve_to_nonoptional_fn().is_none())
    .then(|| slot.substitute_type_vars(bindings))
    .filter(|slot| !slot.contains_type_var())
}

/// A literal's member in its expected member type: like an argument, and a
/// bare tag there names a zero-payload variant of an expected enum (#2733).
fn preprocess_literal_member(
  expr: &Calcit,
  context: Option<ExpectedArgumentContext<'_>>,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &mut ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let form = preprocess_argument_with_offered_return(
    expr,
    context,
    None,
    Some(("collection member".into(), None)),
    scope_defs,
    scope_types,
    file_ns,
    check_warnings,
    call_stack,
  )?;
  // A member is still an argument of the literal's constructor call, so a
  // branch that silently yields nil is rejected as on the plain call path.
  // A slot that declares nullability admits an explicit nil join (`if cond val nil`),
  // never an else-less `if`/`when` that yields `&unit`.
  let nil_policy = if context.is_some_and(|(slot, _, _)| matches!(slot.as_ref(), CalcitTypeAnnotation::Nullable(_, _))) {
    NilBranchPolicy::AllowNilJoinOnly
  } else {
    NilBranchPolicy::RejectAll
  };
  check_value_position_nil_branch(&form, "call argument", nil_policy, scope_types, file_ns, call_stack, None)?;
  Ok(form)
}

/// The expected List, Tuple, Set or Map shape for a collection literal.
fn contextual_literal_type(expr: &Calcit, expected: &Arc<CalcitTypeAnnotation>) -> Option<Arc<CalcitTypeAnnotation>> {
  let Calcit::List(items) = expr else { return None };
  let head = items.first()?;
  let constructor = match head {
    Calcit::Proc(proc) => *proc,
    Calcit::Symbol { sym, .. } => sym.parse::<CalcitProc>().ok()?,
    Calcit::Import(import) if import.ns.as_ref() == calcit::CORE_NS => import.def.parse::<CalcitProc>().ok()?,
    _ => return None,
  };
  if !matches!(constructor, CalcitProc::NativeMap | CalcitProc::List | CalcitProc::Set) {
    return None;
  }

  let expected = CalcitTypeAnnotation::expand_schema_alias(expected);
  let matches_shape = match (constructor, expected.as_ref()) {
    (CalcitProc::NativeMap, CalcitTypeAnnotation::Map(..)) => items.len() % 2 == 1,
    (CalcitProc::List, CalcitTypeAnnotation::Tuple(slots)) => items.len() == slots.len() + 1,
    (CalcitProc::List, CalcitTypeAnnotation::List(_)) | (CalcitProc::Set, CalcitTypeAnnotation::Set(_)) => true,
    _ => false,
  };
  (matches_shape
    && !items.iter().skip(1).any(|item| {
      matches!(item, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) || matches!(item, Calcit::Symbol { sym, .. } if sym.as_ref() == "&")
    }))
  .then_some(expected)
}

#[cfg(not(test))]
static WARN_DYN_METHOD: AtomicBool = AtomicBool::new(false);
#[cfg(not(test))]
static DENY_MIGRATION_WARNINGS: AtomicBool = AtomicBool::new(false);
#[cfg(not(test))]
static STRICT_TYPES: AtomicBool = AtomicBool::new(false);
static VERBOSE_PREPROCESS: AtomicBool = AtomicBool::new(false);
#[cfg(not(test))]
static PROJECT_NAMESPACES: LazyLock<RwLock<HashSet<Arc<str>>>> = LazyLock::new(|| RwLock::new(HashSet::new()));

/// Advisory diagnostics (deprecations) collected during preprocessing. They are
/// reported by `--check-only` but never count as warnings, so a call that still
/// works cannot turn a downstream check red.
static ADVISORIES: Mutex<Vec<LocatedWarning>> = Mutex::new(Vec::new());

/// Option erasures generated by a project macro, keyed by the macro-body location.
/// Each macro body is reported once; the distinct call sites that expanded it are
/// kept so the note can name the first one and the expansion count.
static MACRO_ERASURE_SITES: LazyLock<Mutex<HashMap<String, Vec<String>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSourceUsage {
  pub target_ns: Arc<str>,
  pub target_def: Arc<str>,
  pub location: Option<NodeLocation>,
  pub macro_origin: Vec<String>,
}

/// A processed call tied to its original call head, retained only for semantic queries.
#[derive(Debug, Clone)]
pub struct SourceExpressionEvidence {
  pub location: NodeLocation,
  pub processed: Calcit,
  pub inferred_type: Option<Arc<CalcitTypeAnnotation>>,
  generic_capability: Option<Arc<CalcitTypeAnnotation>>,
}

impl SourceExpressionEvidence {
  /// Query the captured capabilities while preserving the original receiver type.
  pub fn static_method_contracts(&self) -> Option<Vec<(StaticMethodDescriptor, StaticMethodContract)>> {
    let receiver = self.inferred_type.as_ref()?;
    let capability = self.generic_capability.as_ref()?;
    let methods = static_method_descriptors(capability)?;
    let traits = trait_list_from_type(capability)?;
    let mut scope = ScopeTypes::new();
    if let CalcitTypeAnnotation::TypeVar(name) = receiver.as_ref() {
      scope.bind_generic_capability(name.clone(), capability.clone());
    }
    Some(
      methods
        .into_iter()
        .map(|method| {
          let contract = static_method_contract_with_impls(receiver, &method.name, Some(&traits), None, Some(&scope));
          (method, contract)
        })
        .collect(),
    )
  }
}

fn record_generic_source_local(local: &Calcit, scope: &ScopeTypes) {
  if !matches!(local, Calcit::Local(_)) || !SOURCE_EXPRESSION_TRACE.with(|trace| trace.borrow().is_some()) {
    return;
  }
  let Some(annotation) =
    resolve_type_value(local, scope).filter(|annotation| matches!(annotation.as_ref(), CalcitTypeAnnotation::TypeVar(_)))
  else {
    return;
  };
  let Some(location) = local.get_location() else { return };
  SOURCE_EXPRESSION_TRACE.with(|trace| {
    if let Some(trace) = trace.borrow_mut().as_mut() {
      trace.expressions.push(SourceExpressionEvidence {
        location,
        processed: local.clone(),
        generic_capability: scope.generic_capability(&annotation).cloned(),
        inferred_type: Some(annotation),
      });
    }
  });
}

#[derive(Default)]
struct SourceExpressionTrace {
  expressions: Vec<SourceExpressionEvidence>,
  // Identity belongs to the reader tree kept alive for the whole trace, not
  // to a lowered child that happens to carry the same symbol coordinates.
  reader_locations: HashMap<usize, NodeLocation>,
}

#[derive(Default)]
struct ProofErrorCollector {
  /// `ns/def` whose own forms may recover; dependencies compiled on demand
  /// keep failing fast so they are never cached as proven after a recovery.
  owner: String,
  errors: Vec<CalcitErr>,
  /// Set once ordinary checking also rejected a form; enclosing forms then
  /// propagate it instead of retrying the same failure at every level.
  hard_failure: bool,
}

thread_local! {
  static CONTEXTUAL_GENERIC_TYPING: Cell<bool> = const { Cell::new(false) };
  static REQUIRE_ASSERTION_PROOF: Cell<bool> = const { Cell::new(false) };
  /// Set by the default preflight proof: dependencies outside the project
  /// (core and modules) compile ordinarily, since a user cannot fix them.
  static PROOF_PROJECT_ONLY: Cell<bool> = const { Cell::new(false) };
  /// Dependencies already re-proved within the current outer assertion audit.
  /// Reset with the compiled-program checkpoint so no audit result outlives it.
  static AUDIT_PROVEN_DEFS: RefCell<HashSet<(Arc<str>, Arc<str>)>> = RefCell::new(HashSet::new());
  static RESOLVED_SOURCE_USAGE_TRACE: RefCell<Option<Vec<ResolvedSourceUsage>>> = const { RefCell::new(None) };
  static SOURCE_EXPRESSION_TRACE: RefCell<Option<SourceExpressionTrace>> = const { RefCell::new(None) };
  /// Proof-only errors recovered during an opted-in assertion audit. `None`
  /// keeps the default fail-fast behavior.
  static PROOF_ERROR_COLLECTOR: RefCell<Option<ProofErrorCollector>> = const { RefCell::new(None) };
  /// Active while verifying a function body against an individual `:cases` clause.
  static IN_CASE_BODY_VERIFICATION: Cell<bool> = const { Cell::new(false) };
  /// Records every non-core `ns/def` entered during `ensure_ns_def_preprocessed` (#3260).
  static VISITED_DEFS_TRACE: RefCell<Option<HashSet<String>>> = const { RefCell::new(None) };
  /// Scoped configuration for checking unreachable `:features :js-ffi` definitions on demand (#3260).
  static ISOLATED_JS_FFI_SCOPE: RefCell<Option<IsolatedJsFfiScopeConfig>> = const { RefCell::new(None) };
  #[cfg(test)]
  static TEST_WARN_DYN_METHOD: Cell<bool> = const { Cell::new(false) };
  #[cfg(test)]
  static TEST_DENY_MIGRATION_WARNINGS: Cell<bool> = const { Cell::new(false) };
  #[cfg(test)]
  static TEST_STRICT_TYPES: Cell<bool> = const { Cell::new(false) };
  #[cfg(test)]
  static TEST_PROJECT_NAMESPACES: RefCell<HashSet<Arc<str>>> = RefCell::new(HashSet::new());
}

type CompiledDefTargetMap = HashMap<(Arc<str>, Arc<str>), (usize, Option<crate::snapshot::SnapshotTarget>)>;

static COMPILED_DEF_TARGETS: std::sync::LazyLock<std::sync::RwLock<CompiledDefTargetMap>> =
  std::sync::LazyLock::new(|| std::sync::RwLock::new(HashMap::new()));

struct CompiledDefTargetsCheckpoint(CompiledDefTargetMap);

impl CompiledDefTargetsCheckpoint {
  fn capture() -> Self {
    Self(COMPILED_DEF_TARGETS.read().expect("read compiled def targets").clone())
  }
}

impl Drop for CompiledDefTargetsCheckpoint {
  fn drop(&mut self) {
    *COMPILED_DEF_TARGETS.write().expect("write compiled def targets") = std::mem::take(&mut self.0);
  }
}

/// Record every non-core `ns/def` entered by `ensure_ns_def_compiled` inside `f`,
/// including definitions reached only after macro expansion (#3260).
pub fn with_visited_defs_trace<R>(f: impl FnOnce() -> R) -> (R, HashSet<String>) {
  struct Guard(Option<HashSet<String>>);
  impl Drop for Guard {
    fn drop(&mut self) {
      VISITED_DEFS_TRACE.with(|cell| {
        *cell.borrow_mut() = self.0.take();
      });
    }
  }
  let previous = VISITED_DEFS_TRACE.with(|cell| cell.borrow_mut().replace(HashSet::new()));
  let _guard = Guard(previous);
  let out = f();
  let visited = VISITED_DEFS_TRACE.with(|cell| cell.borrow().clone().unwrap_or_default());
  (out, visited)
}

/// Configuration for scoping JS capability checking on unreachable definitions that
/// explicitly declare `:js-ffi` in their own schema `:features` (#3260).
#[derive(Clone)]
pub struct IsolatedJsFfiScopeConfig {
  pub base_target: Option<crate::snapshot::SnapshotTarget>,
  pub base_codegen_mode: bool,
  pub base_feature_policy: HashMap<String, crate::snapshot::FeaturePolicy>,
  pub non_js_reachable: HashSet<String>,
  pub fallback_js_targets: HashMap<String, crate::snapshot::SnapshotTarget>,
}

fn schema_has_js_ffi_feature(schema: &CalcitTypeAnnotation) -> bool {
  match schema {
    CalcitTypeAnnotation::Fn(fn_annot) => fn_annot.features.iter().any(|tag| tag.ref_str() == "js-ffi"),
    CalcitTypeAnnotation::Macro(signature) => signature.features.iter().any(|tag| tag.ref_str() == "js-ffi"),
    _ => schema
      .resolve_to_fn()
      .is_some_and(|fn_annot| fn_annot.features.iter().any(|tag| tag.ref_str() == "js-ffi")),
  }
}

struct IsolatedJsFfiDefGuard {
  prev_target: Option<crate::snapshot::SnapshotTarget>,
  prev_codegen_mode: bool,
  prev_feature_policy: Option<HashMap<String, crate::snapshot::FeaturePolicy>>,
}

impl IsolatedJsFfiDefGuard {
  fn enter(ns: &str, def: &str) -> Option<Self> {
    if static_core::static_core_mode() || calcit::is_bundled_core_ns(ns) {
      return None;
    }
    ISOLATED_JS_FFI_SCOPE.with(|cell| {
      let borrow = cell.borrow();
      let config = borrow.as_ref()?;
      if matches!(
        config.base_target,
        Some(crate::snapshot::SnapshotTarget::Browser | crate::snapshot::SnapshotTarget::Node)
      ) {
        return None;
      }
      let fqn = format!("{ns}/{def}");
      let reachable_from_non_js = config.non_js_reachable.contains(&fqn);
      let schema = program::lookup_def_schema(ns, def);
      let eligible = !reachable_from_non_js && schema_has_js_ffi_feature(schema.as_ref());
      let active_target = program::active_entry_target();

      if eligible {
        if matches!(
          active_target,
          Some(crate::snapshot::SnapshotTarget::Browser | crate::snapshot::SnapshotTarget::Node)
        ) {
          return None;
        }
        let js_target = program::lookup_def_ffi(ns, def)
          .and_then(|ffi| crate::snapshot::parse_ffi_target(&ffi).ok().flatten())
          .filter(|target| {
            matches!(
              target,
              crate::snapshot::SnapshotTarget::Browser | crate::snapshot::SnapshotTarget::Node
            )
          })
          .or_else(|| config.fallback_js_targets.get(&fqn).copied())
          .unwrap_or(crate::snapshot::SnapshotTarget::Browser);
        let prev_codegen_mode = codegen::codegen_mode();
        let prev_feature_policy = if program::active_feature_policy("js-ffi") != crate::snapshot::FeaturePolicy::Error {
          let prev = config.base_feature_policy.clone();
          let mut strict = config.base_feature_policy.clone();
          strict.insert("js-ffi".to_owned(), crate::snapshot::FeaturePolicy::Error);
          program::configure_entry_feature_policy(&strict);
          Some(prev)
        } else {
          None
        };
        program::configure_entry_target(Some(js_target));
        codegen::set_codegen_mode(true);
        Some(Self {
          prev_target: active_target,
          prev_codegen_mode,
          prev_feature_policy,
        })
      } else if active_target != config.base_target || codegen::codegen_mode() != config.base_codegen_mode {
        if !reachable_from_non_js && program::lookup_def_ffi(ns, def).is_some() {
          return None;
        }
        let prev_codegen_mode = codegen::codegen_mode();
        let prev_js_policy = program::active_feature_policy("js-ffi");
        let prev_feature_policy = if config
          .base_feature_policy
          .get("js-ffi")
          .copied()
          .unwrap_or(crate::snapshot::FeaturePolicy::Error)
          != prev_js_policy
        {
          let mut prev = config.base_feature_policy.clone();
          prev.insert("js-ffi".to_owned(), prev_js_policy);
          program::configure_entry_feature_policy(&config.base_feature_policy);
          Some(prev)
        } else {
          None
        };
        program::configure_entry_target(config.base_target);
        codegen::set_codegen_mode(config.base_codegen_mode);
        Some(Self {
          prev_target: active_target,
          prev_codegen_mode,
          prev_feature_policy,
        })
      } else {
        None
      }
    })
  }
}

impl Drop for IsolatedJsFfiDefGuard {
  fn drop(&mut self) {
    program::configure_entry_target(self.prev_target);
    codegen::set_codegen_mode(self.prev_codegen_mode);
    if let Some(policy) = &self.prev_feature_policy {
      program::configure_entry_feature_policy(policy);
    }
  }
}

/// Enable target-aware JS capability scoping for unreachable `:features :js-ffi`
/// definitions encountered directly or via macro expansion inside `f` (#3260).
pub fn with_isolated_js_ffi_scope<R>(config: Option<IsolatedJsFfiScopeConfig>, f: impl FnOnce() -> R) -> R {
  struct Guard(Option<IsolatedJsFfiScopeConfig>);
  impl Drop for Guard {
    fn drop(&mut self) {
      ISOLATED_JS_FFI_SCOPE.with(|cell| {
        *cell.borrow_mut() = self.0.take();
      });
    }
  }
  let previous = ISOLATED_JS_FFI_SCOPE.with(|cell| {
    let mut slot = cell.borrow_mut();
    std::mem::replace(&mut *slot, config)
  });
  let _guard = Guard(previous);
  f()
}

/// Run an explicit assertion audit without changing ordinary compilation policy.
/// Callers must re-preprocess source rather than reuse previously compiled definitions.
pub fn with_assertion_proof<R>(f: impl FnOnce() -> R) -> R {
  // Audit inference deliberately ignores trusted coercion contracts. Its
  // temporary local annotations must not replace ordinary cached output,
  // including on errors or unwinding. Nested audits share the outer checkpoint.
  struct ClearAuditProven;
  impl Drop for ClearAuditProven {
    fn drop(&mut self) {
      AUDIT_PROVEN_DEFS.with(|proven| proven.borrow_mut().clear());
    }
  }
  let outer = !REQUIRE_ASSERTION_PROOF.with(Cell::get);
  let _compiled_checkpoint = outer.then(program::checkpoint_compiled_program);
  let _targets_checkpoint = outer.then(CompiledDefTargetsCheckpoint::capture);
  let _slot_checkpoint = outer.then(calcit::checkpoint_type_slot_declarations);
  let _audit_proven = outer.then(|| {
    AUDIT_PROVEN_DEFS.with(|proven| proven.borrow_mut().clear());
    ClearAuditProven
  });
  with_assertion_proof_policy(true, f)
}

/// Runs a preflight check and then restores the compiled program, so the run
/// or codegen that follows compiles from the same state as without the
/// preflight (JS codegen must not reuse native-compiled definitions).
pub fn with_restored_compiled_program<R>(f: impl FnOnce() -> R) -> R {
  let _compiled_checkpoint = program::checkpoint_compiled_program();
  let _targets_checkpoint = CompiledDefTargetsCheckpoint::capture();
  let _slot_checkpoint = calcit::checkpoint_type_slot_declarations();
  f()
}

/// Run a check under directional assertion proof unless `--no-proof-audit`
/// turned it off (#2121). Ordinary checking then agrees
/// with the strict workflow instead of accepting Dynamic in both directions.
/// The audit restores the compiled program afterwards, so codegen and
/// execution still use ordinary compilation output.
pub fn with_default_proof<R>(f: impl FnOnce() -> R) -> R {
  if !default_proof_enabled() {
    return f();
  }
  struct Restore(bool);
  impl Drop for Restore {
    fn drop(&mut self) {
      PROOF_PROJECT_ONLY.with(|enabled| enabled.set(self.0));
    }
  }
  let _restore = Restore(PROOF_PROJECT_ONLY.with(|enabled| enabled.replace(true)));
  with_assertion_proof(f)
}

static DEFAULT_PROOF_AUDIT: AtomicBool = AtomicBool::new(true);

/// `--no-proof-audit` keeps strict diagnostics but skips the default audit,
/// for programs that still rely on `assert-type` narrowing (#2121).
pub fn set_default_proof_audit(enabled: bool) {
  DEFAULT_PROOF_AUDIT.store(enabled, Ordering::Relaxed);
}

/// Whether check-only, run, test and js run the default assertion-proof audit.
pub fn default_proof_enabled() -> bool {
  strict_types_enabled() && DEFAULT_PROOF_AUDIT.load(Ordering::Relaxed)
}

/// Under the default proof, a dependency outside the project keeps ordinary checking.
fn skips_default_proof(ns: &str) -> bool {
  PROOF_PROJECT_ONLY.with(Cell::get) && !should_emit_project_source_lint(ns)
}

/// [`with_default_proof`] for one check that reports into `check_warnings`.
pub fn check_with_default_proof<R>(check_warnings: &RefCell<Vec<LocatedWarning>>, f: impl FnOnce() -> R) -> R {
  with_default_proof(|| {
    let start = check_warnings.borrow().len();
    let result = f();
    drop_macro_owned_proof_warnings(check_warnings, start);
    result
  })
}

/// Like the strict workflow review, proof re-checks expanded code in the
/// caller's scope: warnings owned by a macro implementation describe syntax
/// production, not the runtime expression. Drop those recorded after `start`
/// while an assertion audit is active; ordinary checking keeps every warning.
pub fn drop_macro_owned_proof_warnings(check_warnings: &RefCell<Vec<LocatedWarning>>, start: usize) {
  if !REQUIRE_ASSERTION_PROOF.with(Cell::get) {
    return;
  }
  let mut warnings = check_warnings.borrow_mut();
  let mut index = 0;
  warnings.retain(|warning| {
    let keep = index < start || !is_macro_owned_warning(warning);
    index += 1;
    keep
  });
}

fn is_macro_owned_warning(warning: &LocatedWarning) -> bool {
  let owner = warning.location();
  matches!(
    program::lookup_def_schema(&owner.ns, &owner.def).as_ref(),
    CalcitTypeAnnotation::Macro(_)
  )
}

fn compiled_def_target_matches(ns: &str, def: &str, compiled: &program::CompiledDef) -> bool {
  if calcit::is_bundled_core_ns(ns) {
    return true;
  }
  let doc_ptr = Arc::as_ptr(&compiled.doc).cast::<u8>() as usize;
  let saved = COMPILED_DEF_TARGETS
    .read()
    .expect("read compiled def targets")
    .get(&(Arc::from(ns), Arc::from(def)))
    .copied();
  let Some((_, compiled_target)) = saved.filter(|(ptr, _)| *ptr == doc_ptr) else {
    return true;
  };
  compiled_target == program::active_entry_target()
}

/// A compiled dependency is reusable outside audits, or once this audit re-proved it,
/// provided it was compiled under a compatible target (#3260).
fn compiled_def_is_reusable(ns: &str, def: &str) -> bool {
  let Some(compiled) = program::lookup_compiled_def(ns, def) else {
    return false;
  };
  compiled_def_target_matches(ns, def, &compiled)
    && (!REQUIRE_ASSERTION_PROOF.with(Cell::get)
      || skips_default_proof(ns)
      || AUDIT_PROVEN_DEFS.with(|proven| proven.borrow().contains(&(Arc::from(ns), Arc::from(def)))))
}

fn mark_audit_proven(ns: &str, def: &str) {
  if REQUIRE_ASSERTION_PROOF.with(Cell::get) {
    AUDIT_PROVEN_DEFS.with(|proven| proven.borrow_mut().insert((Arc::from(ns), Arc::from(def))));
  }
}

fn with_assertion_proof_policy<R>(enabled: bool, f: impl FnOnce() -> R) -> R {
  struct Restore(bool);
  impl Drop for Restore {
    fn drop(&mut self) {
      REQUIRE_ASSERTION_PROOF.with(|enabled| enabled.set(self.0));
    }
  }
  let _restore = Restore(REQUIRE_ASSERTION_PROOF.with(|current| current.replace(enabled)));
  f()
}

/// Re-preprocess one definition and retain the compiler's actual result for source-headed calls.
/// This recovers type evidence when lowering removes every located child of a call.
pub fn trace_definition_source_expressions(
  ns: &str,
  def: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Vec<SourceExpressionEvidence>, CalcitErr> {
  let code = program::lookup_def_code(ns, def).ok_or_else(|| {
    CalcitErr::use_msg_stack_location(
      CalcitErrKind::Var,
      format!("unknown ns/def in program: {ns}/{def}"),
      call_stack,
      Some(NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::new(vec![]))),
    )
    .with_code("E_UNKNOWN_DEFINITION")
  })?;
  let _definition_context = DefinitionContextScope::enter(ns, def, &code);
  let (resolved, expressions) = trace_source_expressions(&code, ns, def, check_warnings, call_stack)?;
  check_top_level_value_schema(ns, def, &code, &resolved, &ScopeTypes::new(), call_stack)?;
  Ok(expressions)
}

/// Trace caller-provided source through the same expression evidence collector.
/// Return the processed form as well so local receiver type evidence is retained.
/// Attached expressions do not need registration in the global definition map.
pub fn trace_source_expressions(
  code: &Calcit,
  ns: &str,
  def: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<(Calcit, Vec<SourceExpressionEvidence>), CalcitErr> {
  trace_source_expressions_with_locations(code, ns, def, check_warnings, call_stack, HashMap::new())
}

/// Trace a Snapshot definition with exact reader identities, including heads
/// such as Proc/Syntax that intentionally have no symbol location of their own.
pub fn trace_snapshot_source_expressions(
  source: &cirru_parser::Cirru,
  ns: &str,
  def: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Vec<SourceExpressionEvidence>, CalcitErr> {
  let code = crate::data::cirru::code_to_calcit(source, ns, def, vec![]).map_err(|message| {
    CalcitErr::use_msg_stack_location(CalcitErrKind::Syntax, message, call_stack, None).with_code("E_SOURCE_PARSE")
  })?;
  fn collect(
    code: &Calcit,
    source: &cirru_parser::Cirru,
    ns: &str,
    def: &str,
    path: &mut Vec<usize>,
    locations: &mut HashMap<usize, NodeLocation>,
  ) {
    if let Calcit::List(items) = code {
      // Tag heads carry no location, so field calls such as `(:a m)` are indexed here too.
      if matches!(items.first(), Some(Calcit::Proc(_) | Calcit::Syntax(..) | Calcit::Tag(_)))
        && let Some(coord) = crate::data::cirru::reader_path_to_source_path(source, path)
          .and_then(|coord| coord.into_iter().map(u16::try_from).collect::<Result<Vec<_>, _>>().ok())
      {
        locations.insert(
          Arc::as_ptr(items) as usize,
          NodeLocation::new(ns.into(), def.into(), Arc::new(coord)),
        );
      }
      for (index, item) in items.iter().enumerate() {
        path.push(index);
        collect(item, source, ns, def, path, locations);
        path.pop();
      }
    }
  }
  let mut locations = HashMap::new();
  collect(&code, source, ns, def, &mut vec![], &mut locations);
  // Attached snippets can reuse a source label without being its definition.
  // Only the registered source owns that definition's parameter contract.
  let owned = program::lookup_def_code(ns, def).is_some_and(|registered| registered == code);
  let _definition_context = owned.then(|| DefinitionContextScope::enter(ns, def, &code));
  // `code` retains every indexed Arc until preprocessing and collection finish.
  let (resolved, expressions) = trace_source_expressions_with_locations(&code, ns, def, check_warnings, call_stack, locations)?;
  if owned {
    check_top_level_value_schema(ns, def, &code, &resolved, &ScopeTypes::new(), call_stack)?;
  }
  Ok(expressions)
}

fn trace_source_expressions_with_locations(
  code: &Calcit,
  ns: &str,
  def: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
  reader_locations: HashMap<usize, NodeLocation>,
) -> Result<(Calcit, Vec<SourceExpressionEvidence>), CalcitErr> {
  let previous = SOURCE_EXPRESSION_TRACE.with(|trace| {
    trace.replace(Some(SourceExpressionTrace {
      expressions: vec![],
      reader_locations,
    }))
  });
  debug_assert!(previous.is_none(), "source expression traces must not be nested");
  let _assignable_locals = AssignableLocalsScope::enter(ns, code);
  let mut scope_types = ScopeTypes::new();
  let result = builtins::meta::with_compiling_def(ns, def, || {
    calcit::with_type_annotation_warning_context(format!("{ns}/{def}"), || {
      let mut compile = || preprocess_expr(code, &HashSet::new(), &mut scope_types, ns, check_warnings, call_stack);
      if matches!(code, Calcit::List(forms) if matches!(forms.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "defmacro"))
      {
        with_assertion_proof_policy(false, compile)
      } else {
        compile()
      }
    })
  });
  let expressions = SOURCE_EXPRESSION_TRACE.with(|trace| trace.replace(previous).unwrap_or_default().expressions);
  result.map(|processed| (processed, expressions))
}

/// A source coordinate is usable only when preprocessing produced one unique call at that path.
pub fn unique_source_expression_at_path<'a>(
  evidence: &'a [SourceExpressionEvidence],
  ns: &str,
  def: &str,
  path: &[usize],
) -> Option<&'a SourceExpressionEvidence> {
  let mut matching = evidence.iter().filter(|item| {
    item.location.ns.as_ref() == ns
      && item.location.def.as_ref() == def
      && item.location.coord.iter().map(|index| usize::from(*index)).eq(path.iter().copied())
  });
  let selected = matching.next()?;
  matching.next().is_none().then_some(selected)
}

/// Re-preprocess one source definition and retain only compiler-resolved definition references.
///
/// The ordinary compiled form intentionally drops source coordinates. Semantic refactors use this
/// opt-in trace instead of guessing from matching leaf text. References produced while expanding a
/// macro remain visible with their macro origin so callers can reject unsafe source rewrites.
pub fn trace_definition_source_usages(
  ns: &str,
  def: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Vec<ResolvedSourceUsage>, CalcitErr> {
  let code = program::lookup_def_code(ns, def).ok_or_else(|| {
    CalcitErr::use_msg_stack_location(
      CalcitErrKind::Var,
      format!("unknown ns/def in program: {ns}/{def}"),
      call_stack,
      Some(NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::new(vec![]))),
    )
    .with_code("E_UNKNOWN_DEFINITION")
  })?;
  trace_source_usages(&code, ns, def, check_warnings, call_stack)
}

/// Preprocess one caller-provided source form while retaining compiler-resolved references.
///
/// Definition-attached tests and examples are stored outside the ordinary definition code map.
/// Semantic refactors wrap those expressions in a synthetic definition and use this entry point
/// so they share the resolver, lexical-shadowing, and macro-origin rules with normal source.
pub fn trace_source_usages(
  code: &Calcit,
  ns: &str,
  def: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Vec<ResolvedSourceUsage>, CalcitErr> {
  let previous = RESOLVED_SOURCE_USAGE_TRACE.with(|trace| trace.replace(Some(Vec::new())));
  debug_assert!(previous.is_none(), "resolved source usage traces must not be nested");
  let _assignable_locals = AssignableLocalsScope::enter(ns, code);
  let mut scope_types = ScopeTypes::new();
  let result = builtins::meta::with_compiling_def(ns, def, || {
    calcit::with_type_annotation_warning_context(format!("{ns}/{def}"), || {
      preprocess_expr(code, &HashSet::new(), &mut scope_types, ns, check_warnings, call_stack)
    })
  });
  let usages = RESOLVED_SOURCE_USAGE_TRACE.with(|trace| trace.replace(previous).unwrap_or_default());
  result.map(|_| usages)
}

fn retain_resolved_source_usage(value: Calcit, source: &Calcit, call_stack: &CallStackList) -> Calcit {
  if let Calcit::Import(import) = &value {
    RESOLVED_SOURCE_USAGE_TRACE.with(|trace| {
      if let Some(usages) = trace.borrow_mut().as_mut() {
        let macro_origin = call_stack
          .0
          .iter()
          .filter(|frame| matches!(frame.kind, StackKind::Macro))
          .map(|frame| format!("{}/{}", frame.ns, frame.def))
          .collect::<Vec<_>>();
        usages.push(ResolvedSourceUsage {
          target_ns: import.ns.clone(),
          target_def: import.def.clone(),
          location: source.get_location(),
          macro_origin,
        });
      }
    });
  }
  value
}

pub fn set_project_namespaces(namespaces: &HashSet<String>) {
  #[cfg(not(test))]
  {
    let mut target = PROJECT_NAMESPACES.write().expect("write project namespaces");
    target.clear();
    target.extend(namespaces.iter().map(|ns| Arc::from(ns.as_str())));
  }
  #[cfg(test)]
  TEST_PROJECT_NAMESPACES.with(|target| {
    let mut target = target.borrow_mut();
    target.clear();
    target.extend(namespaces.iter().map(|ns| Arc::from(ns.as_str())));
  });
}

/// Return true when `file_ns` belongs to the explicitly configured project namespaces.
pub fn is_project_namespace(file_ns: &str) -> bool {
  #[cfg(not(test))]
  {
    let namespaces = PROJECT_NAMESPACES.read().expect("read project namespaces");
    !namespaces.is_empty() && namespaces.contains(file_ns)
  }
  #[cfg(test)]
  TEST_PROJECT_NAMESPACES.with(|namespaces| {
    let namespaces = namespaces.borrow();
    !namespaces.is_empty() && namespaces.contains(file_ns)
  })
}

/// Records a non-failing diagnostic; the same call site reached twice is kept once.
pub fn push_advisory(advisory: LocatedWarning) {
  let mut list = ADVISORIES.lock().expect("lock advisories");
  if !list.contains(&advisory) {
    list.push(advisory);
  }
}

fn advisories_len() -> usize {
  ADVISORIES.lock().expect("lock advisories").len()
}

fn rollback_body_advisories(since: usize, ns: &str, def: &str) {
  let mut list = ADVISORIES.lock().expect("lock advisories");
  let mut index = 0;
  list.retain(|advisory| {
    let location = advisory.location();
    let retain = index < since || location.ns.as_ref() != ns || location.def.as_ref() != def;
    index += 1;
    retain
  });
}

/// Takes the advisories collected so far, oldest first.
pub fn take_advisories() -> Vec<LocatedWarning> {
  MACRO_ERASURE_SITES.lock().expect("lock macro erasure sites").clear();
  // Broad-type notes come from loading, so they lead, now told what the
  // checked calls pass.
  let mut advisories = broad_type_evidence::take_broad_type_advisories();
  advisories.extend(std::mem::take(&mut *ADVISORIES.lock().expect("lock advisories")));
  advisories
}

/// Splits collected advisories into blocking errors (`E_BROAD_TYPE`, #2504;
/// `E_OPTION_ERASED_TO_NIL`, #2124; `E_OPTION_NIL_CHECK`, #2653;
/// `E_UNBOUND_TYPE_SLOT`, #2627;
/// `E_OPEN_WITHOUT_REASON`, #2635) and the
/// non-failing notes.
pub fn split_blocking_advisories(advisories: Vec<LocatedWarning>) -> (Vec<LocatedWarning>, Vec<LocatedWarning>) {
  advisories.into_iter().partition(is_blocking_advisory)
}

pub fn is_blocking_advisory(advisory: &LocatedWarning) -> bool {
  matches!(
    advisory.code(),
    Some(
      crate::snapshot::BROAD_TYPE_ERROR
        | crate::snapshot::OPTION_ERASED_ERROR
        | crate::snapshot::OPTION_NIL_CHECK_ERROR
        | crate::snapshot::UNBOUND_TYPE_SLOT_ERROR
        | crate::snapshot::OPEN_WITHOUT_REASON_ERROR
        | crate::snapshot::LEGACY_NIL_USAGE_ERROR
        | crate::snapshot::LEGACY_DYNAMIC_STYLE_ERROR
        | crate::snapshot::REMOVED_USER_VARIADIC_ERROR
        | crate::snapshot::LEGACY_TYPE_SYNTAX_CODE
        | crate::snapshot::RUNTIME_TYPE_PREDICATE_ERROR
        | "E_STRUCT_INDEX_RAW_ACCESS"
        | "E_AMBIGUOUS_METHOD_DISPATCH"
        | "E_TRAIT_METADATA_INVALID"
        | static_core::DYNAMIC_BOUNDARY_ERROR
        | static_core::REMOVED_TRY_ERROR
    )
  ) || (is_deny_migration_warnings_enabled() && advisory.code() == Some(crate::snapshot::RUNTIME_TYPE_PREDICATE_WARNING))
    || advisory.code().is_some_and(effect_features::is_blocking_code)
}

fn should_emit_project_source_lint(file_ns: &str) -> bool {
  #[cfg(not(test))]
  {
    let namespaces = PROJECT_NAMESPACES.read().expect("read project namespaces");
    namespace_is_project_source(&namespaces, file_ns)
  }
  #[cfg(test)]
  TEST_PROJECT_NAMESPACES.with(|namespaces| namespace_is_project_source(&namespaces.borrow(), file_ns))
}

fn namespace_is_project_source(namespaces: &HashSet<Arc<str>>, file_ns: &str) -> bool {
  namespaces.is_empty() || namespaces.contains(file_ns)
}

fn format_inspect_type_coord(coord: &[u16]) -> String {
  format!("@{}", coord.iter().map(u16::to_string).collect::<Vec<_>>().join("."))
}

thread_local! {
  static PREPROCESS_COMPILE_GUARD: RefCell<HashSet<(Arc<str>, Arc<str>)>> = RefCell::new(HashSet::new());
  /// Lexical capability permissions of the current function being preprocessed.
  /// Invocation metadata such as async stays on the owning callable.
  static CURRENT_FN_FEATURES: RefCell<Option<Arc<HashSet<EdnTag>>>> = const { RefCell::new(None) };
  /// Lexical `(:open ...)` boundary reason of the current function being preprocessed.
  static CURRENT_FN_OPEN_REASON: RefCell<Option<calcit::FnOpenReason>> = const { RefCell::new(None) };
  static PREPROCESS_DEPTH: Cell<usize> = const { Cell::new(0) };
  /// Source expressions in tail position of a function whose declared result is
  /// `JsNullish`. Other expressions in that function remain business code.
  static HOST_NULLISH_RETURN_FORMS: RefCell<HashSet<usize>> = RefCell::new(HashSet::new());
  /// One entry per form being preprocessed, innermost last.
  static HOST_SINK_FRAMES: RefCell<Vec<HostSinkFrameState>> = const { RefCell::new(Vec::new()) };
}

struct HostSinkFrameState {
  /// The form hands its arguments to a JS host.
  is_sink: bool,
  /// The argument being preprocessed fills a `JsNullish` parameter.
  arg_host_nullish: bool,
  /// The source form, for tail-position checks by identity.
  form: Calcit,
  /// The head symbol is a local binding when the frame was entered. The
  /// namespace lookup waits until a reader asks, see `head_is_core`.
  head_is_local: bool,
}

impl HostSinkFrameState {
  /// The head is not a local or project binding that shadows a core form of
  /// the same name, such as a local function called `do` or `or`.
  fn head_is_core(&self) -> bool {
    let Calcit::List(xs) = &self.form else {
      return true;
    };
    match xs.first() {
      Some(Calcit::Symbol { sym, info, .. }) => {
        !self.head_is_local
          && (CalcitSyntax::is_valid(sym)
            || program::resolve_type_name_in_ns(&info.at_ns, sym).is_some_and(|(target, _)| target.as_ref() == calcit::CORE_NS))
      }
      _ => true,
    }
  }

  fn source_ptr(&self) -> usize {
    match &self.form {
      Calcit::List(items) => Arc::as_ptr(items) as usize,
      _ => 0,
    }
  }

  fn takes_host_value(&self) -> bool {
    self.is_sink || self.arg_host_nullish
  }
}

struct HostSinkFrame;

impl HostSinkFrame {
  fn enter(expr: &Calcit, scope_defs: &HashSet<Arc<str>>) -> Option<Self> {
    let Calcit::List(xs) = expr else {
      return None;
    };
    let is_sink = xs.first().is_some_and(is_host_sink_head) || is_postfix_native_call(xs) || is_host_property_write(xs);
    let head_is_local = matches!(xs.first(), Some(Calcit::Symbol { sym, .. }) if scope_defs.contains(sym));
    HOST_SINK_FRAMES.with(|frames| {
      frames.borrow_mut().push(HostSinkFrameState {
        is_sink,
        arg_host_nullish: false,
        form: expr.to_owned(),
        head_is_local,
      })
    });
    Some(Self)
  }

  /// Marks the innermost form as a host sink once its head resolves to an
  /// external-object method, which the raw head cannot show.
  fn mark_current_sink() {
    HOST_SINK_FRAMES.with(|frames| {
      if let Some(top) = frames.borrow_mut().last_mut() {
        top.is_sink = true;
      }
    });
  }

  /// Records whether the argument about to be preprocessed fills a parameter
  /// the callee declares as `JsNullish`, where nil is the declared absence.
  fn set_current_arg_host_nullish(host_nullish: bool) {
    HOST_SINK_FRAMES.with(|frames| {
      if let Some(top) = frames.borrow_mut().last_mut() {
        top.arg_host_nullish = host_nullish;
      }
    });
  }
}

impl Drop for HostSinkFrame {
  fn drop(&mut self) {
    HOST_SINK_FRAMES.with(|frames| {
      frames.borrow_mut().pop();
    });
  }
}

/// Source heads whose arguments go straight to JavaScript: `js/` globals,
/// native method calls, host constructors and host field writes.
fn is_host_sink_head(head: &Calcit) -> bool {
  match head {
    Calcit::Symbol { sym, .. } => {
      let sym = sym.as_ref();
      sym.starts_with("js/")
        || sym.starts_with(".!")
        || sym.starts_with(".?!")
        || matches!(sym, "new" | "js-array" | "js-object" | "js-set" | "aset")
    }
    Calcit::Method(
      _,
      calcit::MethodKind::InvokeNative
      | calcit::MethodKind::InvokeNativeOptional
      | calcit::MethodKind::ExternalInvoke(_)
      | calcit::MethodKind::ExternalSet(_),
    ) => true,
    _ => false,
  }
}

/// `receiver .!method args…`: the native method sits after its receiver.
fn is_postfix_native_call(xs: &CalcitList) -> bool {
  match xs.get(1) {
    Some(Calcit::Symbol { sym, .. }) => sym.starts_with(".!") || sym.starts_with(".?!"),
    Some(Calcit::Method(_, calcit::MethodKind::InvokeNative | calcit::MethodKind::InvokeNativeOptional)) => true,
    _ => false,
  }
}

/// `set!` writes to the host only when its target is a JS property; a
/// lexical-local target is a Calcit binding like any other.
fn is_host_property_write(xs: &CalcitList) -> bool {
  if !xs.first().is_some_and(is_local_assignment) {
    return false;
  }
  match xs.get(1) {
    Some(Calcit::Symbol { sym, .. }) => sym.starts_with("js/"),
    Some(Calcit::List(target)) => match target.first() {
      Some(Calcit::Symbol { sym, .. }) => sym.starts_with(".-"),
      Some(Calcit::Method(_, calcit::MethodKind::Access | calcit::MethodKind::ExternalAccess(_))) => true,
      _ => false,
    },
    _ => false,
  }
}

/// A parameter declared `JsNullish<T>` takes JavaScript null/undefined as its contract.
fn is_js_nullish_param(expected: &Arc<CalcitTypeAnnotation>) -> bool {
  matches!(expected.as_ref(), CalcitTypeAnnotation::Nullable(_, NullableOrigin::JsHost))
}

/// Whether the value of the form currently being preprocessed goes to a JS
/// host: it is an argument of a host call or of a `JsNullish` parameter, or a
/// result branch of an `if`/`match`/`let`/`do` that is such an argument.
/// The innermost frame is the form itself. An ordinary call in between, such
/// as `str`, consumes the value, so the form is no longer at the boundary.
fn current_form_feeds_host() -> bool {
  HOST_SINK_FRAMES.with(|frames| {
    let frames = frames.borrow();
    let Some((current, ancestors)) = frames.split_last() else {
      return false;
    };
    let Some(consumer_index) = ancestors.iter().rposition(HostSinkFrameState::takes_host_value) else {
      return false;
    };
    if consumer_index + 1 == ancestors.len() {
      return true;
    }
    let Calcit::List(items) = &ancestors[consumer_index].form else {
      return false;
    };
    // A postfix native call passes its receiver, item zero, to the host too.
    let first_value = usize::from(!is_postfix_native_call(items));
    let mut result_forms = items.iter().skip(first_value).filter_map(list_ptr).collect::<HashSet<_>>();
    // Every form between the consumer and the current one must pass its
    // value through unchanged: it is a result position of the form outside
    // it, or the macro expansion of that form, such as `let` → `&let`.
    // Each form is a frame of its own, so its head is classified with the
    // bindings in scope where it is written.
    let mut outer: Option<&HostSinkFrameState> = None;
    for frame in ancestors[consumer_index + 1..].iter().chain(std::iter::once(current)) {
      let in_result_position = result_forms.contains(&frame.source_ptr());
      // A form written inside the outer one is a sub-expression, such as a
      // `let` binding value, not its expansion.
      let expands_outer = outer.is_some_and(|outer| !contains_form_ptr(&outer.form, frame.source_ptr()));
      if !in_result_position && !expands_outer {
        return false;
      }
      if frame.head_is_core()
        && let Calcit::List(frame_items) = &frame.form
      {
        result_forms.extend(tail_result_children(frame_items).into_iter().filter_map(list_ptr));
      }
      outer = Some(frame);
    }
    true
  })
}

fn list_ptr(form: &Calcit) -> Option<usize> {
  match form {
    Calcit::List(items) => Some(Arc::as_ptr(items) as usize),
    _ => None,
  }
}

/// Whether the source form `form`, while it is being preprocessed, has a head
/// that is the core form of its name rather than a local or project binding.
fn source_form_head_is_core(form: &Calcit) -> Option<bool> {
  HOST_SINK_FRAMES.with(|frames| {
    frames
      .borrow()
      .iter()
      .rev()
      .find(|frame| same_form(&frame.form, form))
      .map(|frame| frame.head_is_core())
  })
}

fn contains_form_ptr(form: &Calcit, ptr: usize) -> bool {
  match form {
    Calcit::List(items) => items
      .iter()
      .any(|item| matches!(item, Calcit::List(child) if Arc::as_ptr(child) as usize == ptr) || contains_form_ptr(item, ptr)),
    _ => false,
  }
}

fn current_form_is_host_nullish_return() -> bool {
  let source_form = HOST_SINK_FRAMES.with(|frames| frames.borrow().last().map(HostSinkFrameState::source_ptr));
  source_form.is_some_and(|source| HOST_NULLISH_RETURN_FORMS.with(|forms| forms.borrow().contains(&source)))
}

struct HostNullishReturnScope {
  previous: HashSet<usize>,
}

impl HostNullishReturnScope {
  fn enter(forms: HashSet<usize>) -> Self {
    Self {
      previous: HOST_NULLISH_RETURN_FORMS.with(|cell| std::mem::replace(&mut *cell.borrow_mut(), forms)),
    }
  }
}

impl Drop for HostNullishReturnScope {
  fn drop(&mut self) {
    HOST_NULLISH_RETURN_FORMS.with(|cell| *cell.borrow_mut() = std::mem::take(&mut self.previous));
  }
}

thread_local! {
  /// Local names this definition may reassign with `set!`. `None` means the
  /// definition is unknown, so every local counts as assignable.
  static ASSIGNABLE_LOCALS: RefCell<Option<HashSet<Arc<str>>>> = const { RefCell::new(None) };
}

/// Calcit values are immutable, so only a `set!` can make a predicate fact
/// about a local stale. Collect the targets written in the definition source;
/// `note_local_assignment` adds the ones that macro expansion produces.
struct AssignableLocalsScope {
  previous: Option<HashSet<Arc<str>>>,
}

impl AssignableLocalsScope {
  fn enter(ns: &str, source: &Calcit) -> Self {
    // A user macro may emit a `set!` the source does not spell; its targets
    // are only known after expansion, too late for closures compiled before.
    let names = (!uses_assignment_macro(source, ns, &mut HashSet::new())).then(|| {
      let mut names = HashSet::new();
      collect_assignment_targets(source, &mut names);
      names
    });
    Self {
      previous: ASSIGNABLE_LOCALS.with(|cell| cell.replace(names)),
    }
  }
}

fn is_assignment_spelling(text: &str) -> bool {
  matches!(
    text,
    "set!" | "calcit.js/set!" | "|set!" | "\"set!" | "|calcit.js/set!" | "\"calcit.js/set!"
  )
}

/// Whether `expr` names a non-core macro whose source, or a macro it names in
/// turn, mentions `set!` as a symbol or string.
fn uses_assignment_macro(expr: &Calcit, ns: &str, visited: &mut HashSet<(Arc<str>, Arc<str>)>) -> bool {
  match expr {
    Calcit::List(items) => items.iter().any(|item| uses_assignment_macro(item, ns, visited)),
    Calcit::Symbol { sym, .. } => {
      let Some((target_ns, def)) = program::resolve_type_name_in_ns(ns, sym) else {
        return false;
      };
      if target_ns.as_ref() == calcit::CORE_NS || !visited.insert((target_ns.clone(), def.clone())) {
        return false;
      }
      let Some(code) = program::lookup_def_code(&target_ns, &def) else {
        return false;
      };
      matches!(&code, Calcit::List(forms) if matches!(forms.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "defmacro"))
        && (mentions_assignment(&code) || uses_assignment_macro(&code, &target_ns, visited))
    }
    _ => false,
  }
}

fn mentions_assignment(expr: &Calcit) -> bool {
  match expr {
    Calcit::List(items) => items.iter().any(mentions_assignment),
    Calcit::Symbol { sym, .. } | Calcit::Str(sym) => is_assignment_spelling(sym),
    _ => false,
  }
}

impl Drop for AssignableLocalsScope {
  fn drop(&mut self) {
    ASSIGNABLE_LOCALS.with(|cell| *cell.borrow_mut() = self.previous.take());
  }
}

fn assignment_target_name(target: &Calcit) -> Option<Arc<str>> {
  match target {
    Calcit::Symbol { sym, .. } => Some(sym.clone()),
    Calcit::Local(local) => Some(local.sym.clone()),
    _ => None,
  }
}

fn collect_assignment_targets(expr: &Calcit, names: &mut HashSet<Arc<str>>) {
  let Calcit::List(items) = expr else { return };
  if items.first().is_some_and(is_local_assignment)
    && let Some(name) = items.get(1).and_then(assignment_target_name)
  {
    names.insert(name);
  }
  for item in items.iter() {
    collect_assignment_targets(item, names);
  }
}

fn note_local_assignment(expr: &Calcit) {
  if let Calcit::List(items) = expr
    && items.first().is_some_and(is_local_assignment)
    && let Some(name) = items.get(1).and_then(assignment_target_name)
  {
    ASSIGNABLE_LOCALS.with(|cell| {
      if let Some(names) = cell.borrow_mut().as_mut() {
        names.insert(name);
      }
    });
  }
}

fn has_assignable_refinements(scope_types: &ScopeTypes) -> bool {
  ASSIGNABLE_LOCALS.with(|cell| match cell.borrow().as_ref() {
    Some(names) => scope_types.refined_names().any(|name| names.contains(name)),
    None => scope_types.has_refinements(),
  })
}

/// Effects revoke only the refinements of locals that a `set!` may rewrite.
fn invalidate_assignable_refinements(scope_types: &mut ScopeTypes) {
  ASSIGNABLE_LOCALS.with(|cell| match cell.borrow().as_ref() {
    Some(names) => scope_types.invalidate_refinements_where(|name| names.contains(name)),
    None => scope_types.invalidate_refinements(),
  });
}

/// A nil passed directly to a JS host call or a `JsNullish` parameter, or
/// returned from a function that declares a `JsNullish` return, is the host's
/// absence rather than an erasure.
/// A `:js-ffi` feature alone does not exempt the business code around it.
fn option_to_nil_is_host_boundary() -> bool {
  current_form_feeds_host() || current_form_is_host_nullish_return()
}

/// Record only expressions that can supply the function's final value. A
/// nullish return contract must not exempt a binding initializer, condition,
/// or ordinary argument elsewhere in the function body.
fn collect_tail_return_forms(expr: &Calcit, forms: &mut HashSet<usize>) {
  let Calcit::List(items) = expr else {
    return;
  };
  forms.insert(Arc::as_ptr(items) as usize);
  for child in tail_result_children(items) {
    collect_tail_return_forms(child, forms);
  }
}

/// The items of an `if`, `match`, `let`, `&let` or `do` form whose value is
/// the value of the form.
fn tail_result_children(items: &CalcitList) -> Vec<&Calcit> {
  // Source forms still spell `if`/`match` as symbols before preprocessing.
  let head = match items.first() {
    Some(Calcit::Syntax(CalcitSyntax::If, _)) => "if",
    Some(Calcit::Syntax(CalcitSyntax::Match, _)) => "match",
    Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) => "&let",
    Some(Calcit::Symbol { sym, .. }) => sym.as_ref(),
    _ => return vec![],
  };
  match head {
    "if" => items.iter().skip(2).collect(),
    "match" => items
      .iter()
      .skip(2)
      .filter_map(|branch| match branch {
        Calcit::List(pair) if pair.len() == 2 => pair.get(1),
        _ => None,
      })
      .collect(),
    "&let" | "let" if items.len() > 2 => items.get(items.len() - 1).into_iter().collect(),
    "do" if items.len() > 1 => items.get(items.len() - 1).into_iter().collect(),
    _ => vec![],
  }
}

fn host_nullish_return_forms(args: &CalcitList, returns_host_nullish: bool) -> HashSet<usize> {
  if !returns_host_nullish {
    return HashSet::new();
  }
  let Some(body) = args
    .iter()
    .skip(2)
    .filter(|form| !crate::builtins::syntax::is_function_metadata_hint(form))
    .last()
  else {
    return HashSet::new();
  };
  let mut forms = HashSet::new();
  collect_tail_return_forms(body, &mut forms);
  forms
}

/// Restore lexical permissions on every exit, including errors and unwinding.
struct FunctionFeaturesScope {
  previous: Option<Arc<HashSet<EdnTag>>>,
}

fn lexical_function_features(features: Arc<HashSet<EdnTag>>) -> Arc<HashSet<EdnTag>> {
  if features
    .iter()
    .any(|feature| feature.ref_str() == crate::calcit::type_annotation::ASYNC_INVOCATION_FEATURE)
  {
    Arc::new(
      features
        .iter()
        .filter(|feature| feature.ref_str() != crate::calcit::type_annotation::ASYNC_INVOCATION_FEATURE)
        .cloned()
        .collect(),
    )
  } else {
    features
  }
}

impl Drop for FunctionFeaturesScope {
  fn drop(&mut self) {
    CURRENT_FN_FEATURES.with(|cell| *cell.borrow_mut() = self.previous.take());
  }
}

/// Restore lexical `(:open ...)` boundary reason on every exit, including errors and unwinding.
struct FunctionOpenReasonScope {
  previous: Option<calcit::FnOpenReason>,
}

impl Drop for FunctionOpenReasonScope {
  fn drop(&mut self) {
    CURRENT_FN_OPEN_REASON.with(|cell| *cell.borrow_mut() = self.previous.take());
  }
}

fn current_function_allows_runtime_type_predicates() -> bool {
  !static_core::static_core_mode()
    && CURRENT_FN_OPEN_REASON.with(|cell| matches!(*cell.borrow(), Some(calcit::FnOpenReason::Reflect | calcit::FnOpenReason::Decode)))
}

pub(super) fn current_function_allows_nil_literal() -> bool {
  !static_core::static_core_mode()
    && (js_ffi::current_function_has_js_ffi_feature()
      || CURRENT_FN_OPEN_REASON.with(|cell| matches!(*cell.borrow(), Some(calcit::FnOpenReason::Host | calcit::FnOpenReason::Reflect))))
}

pub(super) fn current_function_allows_nil_bridge() -> bool {
  !static_core::static_core_mode()
    && (js_ffi::current_function_has_js_ffi_feature()
      || CURRENT_FN_OPEN_REASON.with(|cell| {
        matches!(
          *cell.borrow(),
          Some(calcit::FnOpenReason::Host | calcit::FnOpenReason::Decode | calcit::FnOpenReason::Reflect)
        )
      }))
}

pub fn set_verbose_preprocess(enabled: bool) {
  VERBOSE_PREPROCESS.store(enabled, Ordering::SeqCst);
}

pub fn verbose_preprocess() -> bool {
  VERBOSE_PREPROCESS.load(Ordering::Relaxed)
}

struct PreprocessTrace {
  ns: Arc<str>,
  def: Arc<str>,
}

impl PreprocessTrace {
  fn enter(ns: &str, def: &str) -> Option<Self> {
    if !VERBOSE_PREPROCESS.load(Ordering::Relaxed) {
      return None;
    }
    PREPROCESS_DEPTH.with(|depth| {
      eprintln!("[verbose] preprocess enter depth={} {ns}/{def}", depth.get());
      depth.set(depth.get() + 1);
    });
    Some(Self {
      ns: Arc::from(ns),
      def: Arc::from(def),
    })
  }
}

impl Drop for PreprocessTrace {
  fn drop(&mut self) {
    PREPROCESS_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
    eprintln!("[verbose] preprocess leave {}/{}", self.ns, self.def);
  }
}

fn with_preprocess_compile_guard<T>(ns: &str, def: &str, f: impl FnOnce() -> Result<T, CalcitErr>) -> Result<Option<T>, CalcitErr> {
  let key = (Arc::from(ns), Arc::from(def));
  let inserted = PREPROCESS_COMPILE_GUARD.with(|guard| guard.borrow_mut().insert(key.clone()));
  if !inserted {
    return Ok(None);
  }

  let result = f();
  PREPROCESS_COMPILE_GUARD.with(|guard| {
    guard.borrow_mut().remove(&key);
  });
  result.map(Some)
}

/// Keep generic inference active while collecting open dispatches throughout a CLI scan.
pub fn dynamic_method_report_context() -> impl Drop {
  struct Restore {
    strict: bool,
    contextual: bool,
  }
  impl Drop for Restore {
    fn drop(&mut self) {
      set_strict_types(self.strict);
      CONTEXTUAL_GENERIC_TYPING.set(self.contextual);
    }
  }
  let restore = Restore {
    strict: strict_types_enabled(),
    contextual: CONTEXTUAL_GENERIC_TYPING.replace(true),
  };
  set_strict_types(false);
  restore
}

pub fn set_warn_dyn_method(enabled: bool) {
  #[cfg(not(test))]
  WARN_DYN_METHOD.store(enabled, Ordering::SeqCst);
  #[cfg(test)]
  TEST_WARN_DYN_METHOD.with(|warn| warn.set(enabled));
}

fn warn_dyn_method_enabled() -> bool {
  #[cfg(not(test))]
  return WARN_DYN_METHOD.load(Ordering::Relaxed);
  #[cfg(test)]
  TEST_WARN_DYN_METHOD.with(Cell::get)
}

pub fn is_warn_dyn_method_enabled() -> bool {
  warn_dyn_method_enabled()
}

pub fn set_deny_migration_warnings(enabled: bool) {
  #[cfg(not(test))]
  DENY_MIGRATION_WARNINGS.store(enabled, Ordering::SeqCst);
  #[cfg(test)]
  TEST_DENY_MIGRATION_WARNINGS.with(|deny| deny.set(enabled));
}

pub fn is_deny_migration_warnings_enabled() -> bool {
  #[cfg(not(test))]
  return DENY_MIGRATION_WARNINGS.load(Ordering::Relaxed);
  #[cfg(test)]
  TEST_DENY_MIGRATION_WARNINGS.with(Cell::get)
}

pub fn set_strict_types(enabled: bool) {
  #[cfg(not(test))]
  STRICT_TYPES.store(enabled, Ordering::SeqCst);
  #[cfg(test)]
  TEST_STRICT_TYPES.with(|strict| strict.set(enabled));
}

fn strict_types_enabled() -> bool {
  #[cfg(not(test))]
  return STRICT_TYPES.load(Ordering::Relaxed);
  #[cfg(test)]
  TEST_STRICT_TYPES.with(Cell::get)
}

pub fn is_strict_types_enabled() -> bool {
  strict_types_enabled()
}

/// Assertion audits and migration scans need the same generic callback bindings as strict checking.
fn contextual_generic_typing_enabled() -> bool {
  strict_types_enabled() || REQUIRE_ASSERTION_PROOF.with(Cell::get) || CONTEXTUAL_GENERIC_TYPING.get()
}

pub(super) fn output_only_callback_generics(
  generics: &[Arc<str>],
  arguments: &[Arc<CalcitTypeAnnotation>],
  rest: Option<&Arc<CalcitTypeAnnotation>>,
) -> HashSet<Arc<str>> {
  // Only defer a callback result variable when the same call has a separate,
  // non-callback argument that can establish it. A result-only variable such
  // as `K` in `Fn<T> -> K` must still be inferred from the callback body when no
  // other argument contributes evidence (for example `group-by`).
  fn unwrap_variadic(annotation: &Arc<CalcitTypeAnnotation>) -> &Arc<CalcitTypeAnnotation> {
    match annotation.as_ref() {
      CalcitTypeAnnotation::Variadic(inner) => inner,
      _ => annotation,
    }
  }
  let ordinary_variables = arguments
    .iter()
    .chain(rest)
    .map(unwrap_variadic)
    .filter(|argument| argument.resolve_to_nonoptional_fn().is_none())
    .flat_map(|argument| crate::calcit::type_annotation::free_type_variable_names(std::slice::from_ref(argument)))
    .filter(|variable| generics.contains(variable))
    .collect::<HashSet<_>>();
  let mut output_only = HashSet::new();
  for argument in arguments.iter().chain(rest).map(unwrap_variadic) {
    let Some(callback) = argument.resolve_to_nonoptional_fn() else {
      continue;
    };
    let mut callback_inputs = callback.arg_types.clone();
    callback_inputs.extend(callback.rest_type.iter().cloned());
    let input_variables = crate::calcit::type_annotation::free_type_variable_names(&callback_inputs);
    let output_variables = crate::calcit::type_annotation::free_type_variable_names(std::slice::from_ref(&callback.return_type));
    for variable in output_variables {
      if ordinary_variables.contains(&variable) && !input_variables.iter().any(|input| input == &variable) {
        output_only.insert(variable);
      }
    }
  }
  output_only
}

/// Callee variables that a callback mentions (as input or result) and that a
/// later ordinary argument also carries, e.g. `Store` and `Op` in
/// `Fn (Fn Store Op (-> Store)) Store Op …`. The callback comes first in
/// source order, so its context must take them from those arguments (#2648).
fn later_evidenced_callback_generics(generics: &[Arc<str>], arguments: &[Arc<CalcitTypeAnnotation>]) -> HashSet<Arc<str>> {
  let names = |annotation: &Arc<CalcitTypeAnnotation>| {
    crate::calcit::type_annotation::free_type_variable_names(std::slice::from_ref(annotation))
      .into_iter()
      .filter(|name| generics.contains(name))
      .collect::<Vec<_>>()
  };
  let mut evidenced = HashSet::new();
  for (index, argument) in arguments.iter().enumerate() {
    if argument.resolve_to_nonoptional_fn().is_none() {
      continue;
    }
    let later = arguments
      .iter()
      .skip(index + 1)
      .filter(|later| later.resolve_to_nonoptional_fn().is_none())
      .flat_map(names)
      .collect::<HashSet<_>>();
    evidenced.extend(names(argument).into_iter().filter(|name| later.contains(name)));
  }
  evidenced
}

/// Generics bound from ordinary arguments before any callback is preprocessed:
/// those only a callback returns, and those a later argument fixes (#2648).
fn pregathered_callback_generics(
  generics: &[Arc<str>],
  arguments: &[Arc<CalcitTypeAnnotation>],
  rest: Option<&Arc<CalcitTypeAnnotation>>,
) -> HashSet<Arc<str>> {
  let mut pregathered = output_only_callback_generics(generics, arguments, rest);
  // Rest values follow every fixed parameter, so they are later evidence too.
  let with_rest = arguments.iter().chain(rest).cloned().collect::<Vec<_>>();
  pregathered.extend(later_evidenced_callback_generics(generics, &with_rest));
  pregathered
}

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
    "parse-cirru-edn" | "try-parse-cirru-edn" => Some((
      "0.62.0",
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
  matches!(
    type_info,
    CalcitTypeAnnotation::Custom(value)
      if matches!(value.as_ref(), Calcit::Tag(tag) if matches!(tag.ref_str().trim_start_matches(':'), "record" | "struct"))
  )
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
  gen_check_warning_code_at(
    message,
    "E_REQUIRED_STRUCT_FIELD_TYPE",
    file_ns,
    attributable_location,
    check_warnings,
  );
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
    .with_code("E_PREDICATE_GUARD_UNPROVEN")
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
    if calcit::type_annotation::type_slot_is_overridden(&name) {
      continue;
    }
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
  for advisory in macro_purity::collect_defmacro_read_file_advisories(ns, def, resolved_code) {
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
    VISITED_DEFS_TRACE.with(|trace| {
      if let Some(set) = trace.borrow_mut().as_mut() {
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
          CalcitErr::use_msg_stack_location(CalcitErrKind::Syntax, message, call_stack, location.clone())
            .with_code("E_DEFINITION_ROOT_INVALID")
        })?;
        crate::snapshot::validate_definition_root(&source, &format!("{ns}/{def}")).map_err(|message| {
          CalcitErr::use_msg_stack_location(CalcitErrKind::Syntax, message, call_stack, location).with_code("E_DEFINITION_ROOT_INVALID")
        })?;
      }
      let _definition_context = DefinitionContextScope::enter(ns, def, &code);
      let _assignable_locals = AssignableLocalsScope::enter(ns, &code);
      let _definition_replay_scope = source_replay::Scope::pause_definition();
      let next_stack = call_stack.extend(ns, def, StackKind::Fn, &code, &[]);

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
      // Macro implementations produce source, not the runtime return evidence
      // of their expansion. Audit the expanded source in the caller's scope;
      // do not borrow or demand runtime proofs from compile-time helpers.
      let is_macro =
        matches!(&code, Calcit::List(forms) if matches!(forms.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "defmacro"));
      let resolved_result = if is_macro || skips_default_proof(ns) {
        with_assertion_proof_policy(false, compile)
      } else {
        compile()
      };
      let resolved_code = resolved_result?;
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
        .with_code("E_UNKNOWN_DEFINITION"),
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
      CalcitTypeAnnotation::Nil | CalcitTypeAnnotation::Nullable(_, _)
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

/// Preprocess a `(with-type-slot (:slot-name TypeExpr) body...)` form.
///
/// The first argument must be a two-element list `(:slot-name TypeExpr)`.
/// The type is resolved and pushed as a scoped override, then all body
/// expressions are preprocessed under that scope, and finally the override
/// is popped. The wrapper is always erased from the preprocessed output.
fn preprocess_with_type_slot_block(
  head_form: &Calcit,
  args: &CalcitList,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &mut ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let head_location = head_form.get_location();
  // --- Parse the binding pair ---
  let Some(binding_expr) = args.first() else {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Arity,
        "with-type-slot expected a binding pair as first argument, e.g. `(:dispatch-op Op)`",
        call_stack,
        head_location,
      )
      .with_code("E_WITH_TYPE_SLOT_BINDING"),
    );
  };

  let Calcit::List(binding_list) = binding_expr else {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Type,
        format!("with-type-slot binding must be a list, got: {binding_expr}"),
        call_stack,
        binding_expr.get_location(),
      )
      .with_code("E_WITH_TYPE_SLOT_BINDING"),
    );
  };

  if binding_list.len() != 2 {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Arity,
        format!(
          "with-type-slot binding must be a 2-element list (:slot-name TypeExpr), got {} elements",
          binding_list.len()
        ),
        call_stack,
        binding_expr.get_location(),
      )
      .with_code("E_WITH_TYPE_SLOT_BINDING"),
    );
  }

  // Slot name (first element of binding pair)
  let slot_name: Arc<str> = match &binding_list[0] {
    Calcit::Tag(tag) => Arc::from(tag.ref_str()),
    Calcit::Str(s) => Arc::from(s.as_ref()),
    other => {
      return Err(
        CalcitErr::use_msg_stack_location(
          CalcitErrKind::Type,
          format!("with-type-slot name must be a tag or string, got: {other}"),
          call_stack,
          other.get_location(),
        )
        .with_code("E_WITH_TYPE_SLOT_BINDING"),
      );
    }
  };

  // Type expression (second element of binding pair — preprocess it first)
  let raw_type_expr = &binding_list[1];
  let processed_type_expr = preprocess_expr(raw_type_expr, scope_defs, scope_types, file_ns, check_warnings, call_stack)?;

  // Resolve the preprocessed expression to a type annotation
  let resolved = match &processed_type_expr {
    Calcit::Import(crate::calcit::CalcitImport { ns, def, .. }) => resolve_program_value_for_preprocess(ns, def, None),
    Calcit::Symbol { sym, info, .. } => resolve_program_value_for_preprocess(&info.at_ns, sym, None),
    other => Some(other.to_owned()),
  };
  let Some(resolved) = resolved else {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Unexpected,
        format!("with-type-slot could not resolve type value for slot `{slot_name}`"),
        call_stack,
        raw_type_expr.get_location(),
      )
      .with_code("E_WITH_TYPE_SLOT_UNRESOLVED"),
    );
  };

  let import_path: Option<(Arc<str>, Arc<str>)> = match &processed_type_expr {
    Calcit::Import(crate::calcit::CalcitImport { ns, def, .. }) => Some((ns.clone(), def.clone())),
    _ => None,
  };

  let type_annotation: Arc<CalcitTypeAnnotation> = if let Some((ns, def)) = &import_path {
    match &resolved {
      Calcit::EnumDef(_) | Calcit::StructDef(_) => {
        Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{def}")), Arc::new(vec![])))
      }
      Calcit::Struct(struct_value) => infer_struct_value_annotation(struct_value, scope_types),
      other => {
        return Err(
          CalcitErr::use_msg_stack_location(
            CalcitErrKind::Unexpected,
            format!(
              "with-type-slot expected an enum or struct import, got: {}",
              brief_type_of_value(other)
            ),
            call_stack,
            raw_type_expr.get_location(),
          )
          .with_code("E_WITH_TYPE_SLOT_VALUE"),
        );
      }
    }
  } else {
    match &resolved {
      Calcit::EnumDef(enum_def) => Arc::new(CalcitTypeAnnotation::Enum(enum_def.to_owned(), Arc::new(vec![]))),
      Calcit::StructDef(struct_def) => Arc::new(CalcitTypeAnnotation::Struct(struct_def.to_owned(), Arc::new(vec![]))),
      Calcit::Struct(struct_value) => infer_struct_value_annotation(struct_value, scope_types),
      other => match infer_type_from_expr(other, scope_types) {
        Some(inferred)
          if matches!(
            inferred.as_ref(),
            CalcitTypeAnnotation::Enum(_, _) | CalcitTypeAnnotation::Struct(_, _)
          ) =>
        {
          inferred
        }
        _ => {
          return Err(
            CalcitErr::use_msg_stack_location(
              CalcitErrKind::Unexpected,
              format!(
                "with-type-slot expected an enum, struct, or record as type value, got: {}",
                brief_type_of_value(other)
              ),
              call_stack,
              raw_type_expr.get_location(),
            )
            .with_code("E_WITH_TYPE_SLOT_VALUE"),
          );
        }
      },
    }
  };

  let body_args = args.drop_left();
  if body_args.is_empty() {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Arity,
        "with-type-slot expected at least one body expression",
        call_stack,
        head_location,
      )
      .with_code("E_WITH_TYPE_SLOT_BODY"),
    );
  }

  // Push the scoped override
  push_type_slot_override(slot_name.clone(), type_annotation.clone());

  // Preprocess body expressions under the override
  let mut preprocessed_body: Vec<Calcit> = Vec::with_capacity(body_args.len());
  let mut preprocess_err: Option<CalcitErr> = None;
  let last_index = body_args.len() - 1;
  for (index, expr) in body_args.iter().enumerate() {
    // The last body expression is the value of the whole form, so the type
    // offered to `with-type-slot` reaches it one depth level down (#2733).
    let _tail = (index == last_index).then(tail_context::TailScope::forward);
    match preprocess_expr(expr, scope_defs, scope_types, file_ns, check_warnings, call_stack) {
      Ok(form) => {
        condition_evidence::establish_normal_exit(&form, scope_types);
        preprocessed_body.push(form);
      }
      Err(e) => {
        preprocess_err = Some(e);
        break;
      }
    }
  }

  // Resolve lexical references to `slot_name` on the compiled body before popping the override
  // so downstream lowering sees the exact scoped binding without leaking it globally.
  if preprocess_err.is_none() {
    for form in &mut preprocessed_body {
      let (next, changed) = erase_scoped_type_slot_in_calcit(form, &slot_name, &type_annotation);
      if changed {
        *form = next;
      }
    }
  }

  // Always pop the override, even on error
  pop_type_slot_override(&slot_name);

  if let Some(e) = preprocess_err {
    return Err(e);
  }

  // The binding is compile-time-only and must never escape into runtime/codegen.
  if preprocessed_body.len() == 1 {
    return Ok(preprocessed_body.remove(0));
  }
  // `do` expands to `&let () body...`; construct the expanded sequence directly so
  // already-preprocessed body expressions are not expanded or checked a second time.
  let mut result_items = vec![
    Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from(file_ns)),
    Calcit::from(CalcitList::default()),
  ];
  result_items.extend(preprocessed_body);
  Ok(Calcit::from(CalcitList::from(result_items.as_slice())))
}

fn erase_scoped_type_slot_in_calcit(form: &Calcit, slot_name: &str, bound_ty: &Arc<CalcitTypeAnnotation>) -> (Calcit, bool) {
  match form {
    Calcit::Fn { id, info } => {
      let mut updated = info.as_ref().clone();
      let mut changed = false;
      for arg_ty in &mut updated.arg_types {
        let next = crate::calcit::type_annotation::substitute_type_slot_in_annotation(arg_ty, slot_name, bound_ty);
        if next != *arg_ty {
          *arg_ty = next;
          changed = true;
        }
      }
      if let Some(rest_ty) = &mut updated.rest_type {
        let next = crate::calcit::type_annotation::substitute_type_slot_in_annotation(rest_ty, slot_name, bound_ty);
        if next != *rest_ty {
          *rest_ty = next;
          changed = true;
        }
      }
      let next_ret = crate::calcit::type_annotation::substitute_type_slot_in_annotation(&updated.return_type, slot_name, bound_ty);
      if next_ret != updated.return_type {
        updated.return_type = next_ret;
        changed = true;
      }
      for stmt in &mut updated.body {
        let (next, stmt_changed) = erase_scoped_type_slot_in_calcit(stmt, slot_name, bound_ty);
        if stmt_changed {
          *stmt = next;
          changed = true;
        }
      }
      if changed {
        (
          Calcit::Fn {
            id: id.clone(),
            info: Arc::new(updated),
          },
          true,
        )
      } else {
        (form.to_owned(), false)
      }
    }
    Calcit::Local(local) => {
      let replaced = crate::calcit::type_annotation::substitute_type_slot_in_annotation(&local.type_info, slot_name, bound_ty);
      if replaced == local.type_info {
        (form.to_owned(), false)
      } else {
        let mut updated = local.to_owned();
        updated.type_info = replaced;
        (Calcit::Local(updated), true)
      }
    }
    Calcit::List(items) => {
      if let crate::calcit::CalcitCallKind::TypedFnHint(sig, generated) = items.call_kind() {
        let fn_ty = Arc::new(CalcitTypeAnnotation::Fn(sig.clone()));
        let replaced = crate::calcit::type_annotation::substitute_type_slot_in_annotation(&fn_ty, slot_name, bound_ty);
        if replaced != fn_ty
          && let CalcitTypeAnnotation::Fn(resolved_sig) = replaced.as_ref()
        {
          let head = items
            .first()
            .cloned()
            .unwrap_or_else(|| Calcit::Syntax(CalcitSyntax::HintFn, Arc::from(calcit::CORE_NS)));
          let rebuilt = CalcitList::executable(
            vec![head, resolved_sig.to_schema_calcit()],
            crate::calcit::CalcitCallKind::TypedFnHint(resolved_sig.clone(), *generated),
          );
          return (Calcit::List(Arc::new(rebuilt)), true);
        }
      } else if let Some(Calcit::Syntax(CalcitSyntax::HintFn, ns)) = items.first()
        && let Some(parsed) = CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form(form)
          .or_else(|| CalcitTypeAnnotation::extract_fn_annotation_from_hint_form(form))
      {
        let replaced = crate::calcit::type_annotation::substitute_type_slot_in_annotation(&parsed, slot_name, bound_ty);
        if replaced != parsed
          && let CalcitTypeAnnotation::Fn(fn_annot) = replaced.as_ref()
        {
          return (
            Calcit::from(CalcitList::from(
              [Calcit::Syntax(CalcitSyntax::HintFn, ns.clone()), fn_annot.to_schema_calcit()].as_slice(),
            )),
            true,
          );
        }
      }
      let mut changed = false;
      let mut out = Vec::with_capacity(items.len());
      for item in items.iter() {
        let (next, item_changed) = erase_scoped_type_slot_in_calcit(item, slot_name, bound_ty);
        if item_changed {
          changed = true;
        }
        out.push(next);
      }
      if changed {
        let rebuilt = CalcitList::executable(out, items.call_kind().clone());
        (Calcit::List(Arc::new(rebuilt)), true)
      } else {
        (form.to_owned(), false)
      }
    }
    _ => (form.to_owned(), false),
  }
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

fn resolve_trait_def_from_source_code(code: &Calcit, file_ns: &str) -> Option<CalcitTrait> {
  if let Calcit::Thunk(thunk) = code {
    return resolve_trait_def_from_source_code(thunk.get_code(), file_ns);
  }

  let Calcit::List(items) = code else {
    return None;
  };

  if let Some(head) = items.first()
    && (matches!(head, Calcit::Syntax(CalcitSyntax::Quote, _))
      || matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "quote")
      || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == calcit::CORE_NS && &**def == "quote"))
    && let Some(inner) = items.get(1)
  {
    return resolve_trait_def_from_source_code(inner, file_ns);
  }

  let head = items.first()?;
  if matches!(head, Calcit::Proc(CalcitProc::NativeTraitNew))
    || matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "&trait::new")
    || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == calcit::CORE_NS && &**def == "&trait::new")
  {
    return parse_trait_new_source(items.as_ref(), file_ns);
  }
  if matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "deftrait")
    || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == calcit::CORE_NS && &**def == "deftrait")
  {
    return parse_deftrait_source(items.as_ref(), file_ns);
  }
  if (matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "def")
    || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == calcit::CORE_NS && &**def == "def"))
    && items.len() == 3
    && let Some(inner) = items.get(2)
  {
    return resolve_trait_def_from_source_code(inner, file_ns);
  }

  None
}

pub fn lookup_source_backed_trait_def(ns: &str, def: &str) -> Option<CalcitTrait> {
  thread_local! {
    static ACTIVE_SOURCE_TRAITS: RefCell<Vec<(String, String)>> = const { RefCell::new(vec![]) };
  }
  // A requires cycle is reported by the declaration check; resolution stops
  // at the repeated origin instead of recursing without bound.
  let key = (ns.to_owned(), def.to_owned());
  if ACTIVE_SOURCE_TRAITS.with(|active| active.borrow().contains(&key)) {
    return None;
  }
  ACTIVE_SOURCE_TRAITS.with(|active| active.borrow_mut().push(key));
  let resolved = program::lookup_def_code(ns, def).and_then(|code| resolve_trait_def_from_source_code(&code, ns));
  ACTIVE_SOURCE_TRAITS.with(|active| {
    active.borrow_mut().pop();
  });
  resolved
}

/// Resolve a source-declared trait without running project initialization.
pub fn resolve_source_trait_instance_type(ns: &str, def: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  lookup_source_backed_trait_def(ns, def)
    .map(|trait_def| Arc::new(CalcitTypeAnnotation::Trait(Arc::new(trait_def.with_definition_ref(ns, def)))))
}

fn parse_trait_name_from_source(form: &Calcit) -> Option<EdnTag> {
  match form {
    Calcit::Symbol { sym, .. } | Calcit::Str(sym) => Some(EdnTag::from(sym.as_ref())),
    Calcit::Tag(tag) => Some(tag.to_owned()),
    _ => None,
  }
}

fn parse_trait_method_name_from_source(form: &Calcit) -> Option<EdnTag> {
  match form {
    Calcit::Method(name, _) | Calcit::Symbol { sym: name, .. } | Calcit::Str(name) => Some(EdnTag::from(name.as_ref())),
    Calcit::Tag(tag) => Some(tag.to_owned()),
    _ => None,
  }
}

fn parse_trait_member_kind_from_source(form: &Calcit) -> CalcitTraitMemberKind {
  match form {
    Calcit::Tag(_) => CalcitTraitMemberKind::Field,
    _ => CalcitTraitMemberKind::Method,
  }
}

type TraitMemberSpecs = (Vec<EdnTag>, Vec<Arc<CalcitTypeAnnotation>>, Vec<CalcitTraitMemberKind>);

fn parse_trait_method_specs_from_source<'a>(items: impl Iterator<Item = &'a Calcit>, file_ns: &str) -> Option<TraitMemberSpecs> {
  let mut methods: Vec<EdnTag> = vec![];
  let mut method_types: Vec<Arc<CalcitTypeAnnotation>> = vec![];
  let mut member_kinds: Vec<CalcitTraitMemberKind> = vec![];

  for item in items {
    let Calcit::List(entry) = item else {
      return None;
    };
    if entry.len() != 2 {
      return None;
    }

    let method_name = parse_trait_method_name_from_source(entry.first()?)?;
    let member_kind = parse_trait_member_kind_from_source(entry.first()?);
    let type_form = crate::builtins::meta::qualify_trait_member_type_form(entry.get(1)?, file_ns);
    let method_type = calcit::with_type_annotation_warning_context(format!("trait:{}", method_name.ref_str()), || {
      if matches!(member_kind, CalcitTraitMemberKind::Method) {
        CalcitTypeAnnotation::parse_type_annotation_form_with_generics(&type_form, &[])
      } else {
        CalcitTypeAnnotation::parse_type_annotation_form(&type_form)
      }
    });
    methods.push(method_name);
    method_types.push(method_type);
    member_kinds.push(member_kind);
  }

  Some((methods, method_types, member_kinds))
}

/// Whether a `deftrait` source entry is a `(requires Parent)` clause; the legacy
/// `('requires Parent)` head is still accepted.
fn is_trait_requires_entry(item: &Calcit) -> bool {
  let Calcit::List(entry) = item else { return false };
  match entry.first() {
    Some(Calcit::Symbol { sym, .. }) => sym.as_ref() == "requires",
    Some(Calcit::List(head)) => {
      head.len() == 2
        && (matches!(head.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
          || matches!(head.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "quote"))
        && matches!(head.get(1), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "requires")
    }
    _ => false,
  }
}

/// Resolve a parent trait reference written in `file_ns` to its definition.
pub(crate) fn resolve_trait_reference_target(form: &Calcit, file_ns: &str) -> Option<(Arc<str>, Arc<str>)> {
  match form {
    Calcit::Import(CalcitImport { ns, def, .. }) => Some((ns.clone(), def.clone())),
    Calcit::Symbol { sym, .. } => {
      let raw_name = sym.as_ref();
      if let Some((ns, name)) = raw_name.rsplit_once('/') {
        let target_ns = program::lookup_ns_target_in_import(file_ns, ns).unwrap_or_else(|| Arc::from(ns));
        Some((target_ns, Arc::from(name)))
      } else if program::has_def_code(file_ns, raw_name) {
        Some((Arc::from(file_ns), sym.clone()))
      } else if let Some(target_ns) = program::lookup_def_target_in_import(file_ns, raw_name) {
        Some((target_ns, sym.clone()))
      } else if program::has_def_code(calcit::CORE_NS, raw_name) {
        Some((Arc::from(calcit::CORE_NS), sym.clone()))
      } else {
        None
      }
    }
    _ => None,
  }
}

/// Source-backed parents of a trait; unresolved references are left to the
/// declaration check, which reports them with `E_TRAIT_REQUIRES`.
fn resolve_trait_requires_from_source<'a>(parents: impl Iterator<Item = &'a Calcit>, file_ns: &str) -> Vec<Arc<CalcitTrait>> {
  parents
    .filter_map(|parent| {
      let (ns, def) = resolve_trait_reference_target(parent, file_ns)?;
      lookup_source_backed_trait_def(&ns, &def).map(|trait_def| Arc::new(trait_def.with_definition_ref(&ns, &def)))
    })
    .collect()
}

fn with_source_requires(mut trait_def: CalcitTrait, requires: Vec<Arc<CalcitTrait>>) -> CalcitTrait {
  trait_def.requires = Arc::new(requires);
  trait_def
}

fn is_trait_types_entry(item: &Calcit) -> bool {
  matches!(item, Calcit::List(entry) if matches!(entry.first(), Some(Calcit::Tag(tag)) if tag.ref_str() == "types"))
}

fn parse_trait_associated_types_from_source<'a>(
  items: impl Iterator<Item = &'a Calcit>,
) -> Vec<crate::calcit::CalcitAssociatedTypeDecl> {
  let mut out = Vec::new();
  for item in items {
    match item {
      Calcit::Tag(tag) => out.push(crate::calcit::CalcitAssociatedTypeDecl::simple(tag.to_owned())),
      Calcit::Symbol { sym, .. } | Calcit::Str(sym) => out.push(crate::calcit::CalcitAssociatedTypeDecl::simple(EdnTag::new(
        sym.trim_start_matches('\''),
      ))),
      Calcit::List(parts) => {
        let offset = usize::from(
          matches!(parts.first(), Some(Calcit::Proc(CalcitProc::List)))
            || matches!(parts.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "[]")
            || matches!(parts.first(), Some(Calcit::Import(CalcitImport { ns, def, .. })) if &**ns == calcit::CORE_NS && &**def == "[]"),
        );
        let Some(head) = parts.get(offset) else {
          continue;
        };
        let assoc_name = match head {
          Calcit::Tag(tag) => tag.to_owned(),
          Calcit::Symbol { sym, .. } | Calcit::Str(sym) => EdnTag::new(sym.trim_start_matches('\'')),
          _ => continue,
        };
        let mut params = Vec::new();
        for p in parts.iter().skip(offset + 1) {
          match p {
            Calcit::Tag(tag) => params.push(Arc::from(tag.ref_str())),
            Calcit::Symbol { sym, .. } | Calcit::Str(sym) => params.push(Arc::from(sym.trim_start_matches('\''))),
            _ => {}
          }
        }
        out.push(crate::calcit::CalcitAssociatedTypeDecl::generic(assoc_name, params));
      }
      _ => {}
    }
  }
  out
}

fn parse_trait_new_source(items: &CalcitList, file_ns: &str) -> Option<CalcitTrait> {
  let name = parse_trait_name_from_source(items.get(1)?)?;
  let Calcit::List(method_specs) = items.get(2)? else { return None };
  let (methods, method_types, member_kinds) = parse_trait_method_specs_from_source(method_specs.iter(), file_ns)?;
  let mut trait_def = CalcitTrait::new_with_member_kinds(name, methods, method_types, Some(member_kinds));
  let requires = match items.get(3) {
    None => vec![],
    Some(Calcit::List(parents)) => resolve_trait_requires_from_source(
      parents.iter().filter(|item| {
        !matches!(item, Calcit::Proc(CalcitProc::List)) && !matches!(item, Calcit::Symbol { sym, .. } if sym.as_ref() == "[]")
      }),
      file_ns,
    ),
    Some(_) => return None,
  };
  if let Some(Calcit::List(assoc_items)) = items.get(4) {
    let assoc_types = parse_trait_associated_types_from_source(assoc_items.iter().filter(|item| {
      !matches!(item, Calcit::Proc(CalcitProc::List)) && !matches!(item, Calcit::Symbol { sym, .. } if sym.as_ref() == "[]")
    }));
    trait_def.associated_types = Arc::new(assoc_types);
  }
  Some(with_source_requires(trait_def, requires))
}

fn parse_deftrait_source(items: &CalcitList, file_ns: &str) -> Option<CalcitTrait> {
  let name = parse_trait_name_from_source(items.get(1)?)?;
  let (methods, method_types, member_kinds) = parse_trait_method_specs_from_source(
    items
      .iter()
      .skip(2)
      .filter(|item| !is_trait_requires_entry(item) && !is_trait_types_entry(item)),
    file_ns,
  )?;
  let parents = items
    .iter()
    .skip(2)
    .filter(|item| is_trait_requires_entry(item))
    .filter_map(|item| match item {
      Calcit::List(entry) if entry.len() == 2 => entry.get(1),
      _ => None,
    })
    .collect::<Vec<_>>();
  let mut assoc_types = Vec::new();
  for entry in items.iter().skip(2).filter(|item| is_trait_types_entry(item)) {
    if let Calcit::List(list) = entry {
      assoc_types.extend(parse_trait_associated_types_from_source(list.iter().skip(1)));
    }
  }
  let mut trait_def = CalcitTrait::new_with_member_kinds(name, methods, method_types, Some(member_kinds));
  trait_def.associated_types = Arc::new(assoc_types);
  Some(with_source_requires(
    trait_def,
    resolve_trait_requires_from_source(parents.into_iter(), file_ns),
  ))
}

fn resolve_where_bound_type_for_body(bound: &crate::calcit::CalcitGenericBound, file_ns: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  let mut traits = Vec::with_capacity(bound.traits.len());
  for trait_ref in bound.traits.iter() {
    // #2611: a family bound (`AnyEnum`, `AnyStruct`) is its own evidence; it
    // names no trait definition to resolve.
    if !trait_ref.methods.is_empty() || crate::calcit::type_annotation::family_of_bound_trait(trait_ref).is_some() {
      traits.push(trait_ref.clone());
      continue;
    }

    let raw_name = trait_ref.name.ref_str();
    let (trait_ns, trait_name) = if let Some((ns, name)) = raw_name.rsplit_once('/') {
      let target_ns = program::lookup_ns_target_in_import(file_ns, ns).unwrap_or_else(|| Arc::from(ns));
      (target_ns, Arc::from(name))
    } else if program::has_def_code(file_ns, raw_name) {
      (Arc::from(file_ns), Arc::from(raw_name))
    } else if let Some(target_ns) = program::lookup_def_target_in_import(file_ns, raw_name) {
      (target_ns, Arc::from(raw_name))
    } else if program::has_def_code(calcit::CORE_NS, raw_name) {
      (Arc::from(calcit::CORE_NS), Arc::from(raw_name))
    } else {
      return None;
    };

    let resolved = program::lookup_def_code(&trait_ns, &trait_name)
      .and_then(|code| resolve_trait_def_from_source_code(&code, &trait_ns))?
      .with_definition_ref(&trait_ns, &trait_name);
    traits.push(Arc::new(resolved));
  }

  match traits.len() {
    0 => None,
    1 => Some(Arc::new(CalcitTypeAnnotation::Trait(traits.remove(0)))),
    _ => Some(Arc::new(CalcitTypeAnnotation::TraitSet(Arc::new(traits)))),
  }
}

/// Resolve named types declared in the same lexical scope, such as a `defstruct`
/// bound by an enclosing `let`. Program-level `TypeRef` resolution cannot see
/// those definitions, so retaining the symbolic reference would make otherwise
/// precise function parameters fall back to `Dynamic` inside the body.
fn resolve_local_type_refs_for_body(annotation: Arc<CalcitTypeAnnotation>, scope_types: &ScopeTypes) -> Arc<CalcitTypeAnnotation> {
  let annotation = scope_types.resolve_generic_aliases(annotation);
  map_all_type_references(
    annotation,
    &|name, resolved_args| {
      let lookup_name = name.trim_start_matches('\'').trim_start_matches(':');
      // A qualified declaration is not an alias for a same-named local type.
      let local_type = scope_types.type_reference(lookup_name);
      match local_type.map(AsRef::as_ref) {
        Some(CalcitTypeAnnotation::StructDef(struct_def)) | Some(CalcitTypeAnnotation::Struct(struct_def, _)) => {
          Arc::new(CalcitTypeAnnotation::Struct(struct_def.clone(), resolved_args))
        }
        Some(CalcitTypeAnnotation::EnumDef(enum_def)) | Some(CalcitTypeAnnotation::Enum(enum_def, _)) => {
          Arc::new(CalcitTypeAnnotation::Enum(enum_def.clone(), resolved_args))
        }
        Some(CalcitTypeAnnotation::Trait(trait_def)) if resolved_args.is_empty() => {
          Arc::new(CalcitTypeAnnotation::Trait(trait_def.clone()))
        }
        Some(local_type) if resolved_args.is_empty() => match local_type.as_trait_definition() {
          Some(trait_def) => Arc::new(CalcitTypeAnnotation::Trait(Arc::new(trait_def.clone()))),
          None => Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), resolved_args)),
        },
        _ => Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), resolved_args)),
      }
    },
    &|trait_def| trait_def,
    &|trait_def| {
      if trait_def.runtime_id.is_none() && trait_def.methods.is_empty() && trait_def.requires.is_empty() {
        let lookup_name = trait_def.name.ref_str().trim_start_matches('\'').trim_start_matches(':');
        if trait_def.definition_ref.is_none()
          && let Some(local_type) = scope_types.type_reference(lookup_name)
        {
          if let CalcitTypeAnnotation::Trait(resolved) = local_type.as_ref() {
            return resolved.clone();
          }
          if let Some(resolved) = local_type.as_trait_definition() {
            return Arc::new(resolved.clone());
          }
        }
      }
      trait_def
    },
  )
}

/// Resolve a parsed type form in the active lexical scope, preferring local
/// `StructDef` / `EnumDef` bindings over same-named global definitions.
pub(super) fn resolve_type_form_in_scope(
  raw_form: &Calcit,
  parsed_form: &Calcit,
  lexical_generics: &[Arc<str>],
  scope_types: &ScopeTypes,
) -> Arc<CalcitTypeAnnotation> {
  let local_nominal_type = match raw_form {
    Calcit::Symbol { sym, .. } if !sym.starts_with('\'') => {
      scope_types.type_reference(sym).and_then(|type_info| match type_info.as_ref() {
        CalcitTypeAnnotation::StructDef(struct_def) | CalcitTypeAnnotation::Struct(struct_def, _) => {
          Some(Arc::new(CalcitTypeAnnotation::struct_type(struct_def.clone())))
        }
        CalcitTypeAnnotation::EnumDef(enum_def) | CalcitTypeAnnotation::Enum(enum_def, _) => {
          Some(Arc::new(CalcitTypeAnnotation::enum_type(enum_def.clone())))
        }
        _ => None,
      })
    }
    _ => None,
  };
  let parsed =
    local_nominal_type.unwrap_or_else(|| CalcitTypeAnnotation::parse_type_annotation_form_with_generics(parsed_form, lexical_generics));
  resolve_local_type_refs_for_body(parsed, scope_types)
}

/// Resolve a qualified source-backed trait reference when an expression-level
/// type assertion carries it outside a function schema. Structs and enums have
/// global `TypeRef` resolvers; traits need the same source lookup so JS
/// external-object lowering does not fall back to dynamic method dispatch.
fn resolve_program_trait_refs_for_body(annotation: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  let resolve_trait = |name: &str| {
    let normalized = name.trim_start_matches('\'').trim_start_matches(':');
    let (ns, def) = normalized.rsplit_once('/')?;
    lookup_source_backed_trait_def(ns, def).map(|trait_def| Arc::new(trait_def.with_definition_ref(ns, def)))
  };
  map_all_type_references(
    annotation,
    &|name, resolved_args| {
      if !resolved_args.is_empty() {
        return Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), resolved_args));
      }
      resolve_trait(name)
        .map(|trait_def| Arc::new(CalcitTypeAnnotation::Trait(trait_def)))
        .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), resolved_args)))
    },
    &|trait_def| trait_def,
    &|trait_def| {
      if trait_def.runtime_id.is_none() && trait_def.methods.is_empty() && trait_def.requires.is_empty() {
        let target = trait_def.definition_ref.as_deref().unwrap_or_else(|| trait_def.name.ref_str());
        if let Some(resolved) = resolve_trait(target) {
          return resolved;
        }
      }
      trait_def
    },
  )
}

/// A descriptor alias retains its declaring trait's method contract.
fn resolve_trait_method_type(trait_def: &CalcitTrait, annotation: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  let qualified = match trait_def.definition_ref.as_deref().and_then(|name| name.rsplit_once('/')) {
    Some((ns, _)) => resolve_namespace_type_refs_for_body(annotation, ns),
    None => resolve_namespace_type_refs_for_body(annotation, calcit::CORE_NS),
  };
  resolve_program_trait_refs_for_body(qualified)
}

fn unwrap_named_body_parameter_type(annotation: Arc<CalcitTypeAnnotation>, parameter: Option<&Arc<str>>) -> Arc<CalcitTypeAnnotation> {
  let Some(parameter) = parameter else {
    return annotation;
  };
  match annotation.as_ref() {
    CalcitTypeAnnotation::TypeRef(label, args)
      if args.len() == 1 && label.rsplit('/').next().is_some_and(|name| name == parameter.as_ref()) =>
    {
      args.first().expect("checked one named parameter type").clone()
    }
    _ => annotation,
  }
}

fn lookup_trait_ns_def_for_preprocess(
  raw_ns: &str,
  raw_def: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Option<Arc<CalcitTrait>>, CalcitErr> {
  ensure_ns_def_compiled(raw_ns, raw_def, check_warnings, call_stack)?;
  Ok(
    program::lookup_compiled_def(raw_ns, raw_def)
      .and_then(|compiled| compiled.source_code)
      .and_then(|code| resolve_trait_def_from_source_code(&code, raw_ns))
      .map(|trait_def| trait_def.with_definition_ref(raw_ns, raw_def))
      .map(Arc::new),
  )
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
      .with_code("E_UNKNOWN_DEFINITION"),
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

/// Collect every proof-only error found under `f` instead of stopping at the first.
/// A form whose audit fails but whose ordinary checking succeeds records the audit
/// error and continues with the ordinary result, so later forms are still audited.
/// Errors that ordinary checking also rejects still stop preprocessing.
pub fn with_proof_error_collection<R>(ns: &str, def: &str, f: impl FnOnce() -> R) -> (R, Vec<CalcitErr>) {
  struct Restore(Option<ProofErrorCollector>);
  impl Drop for Restore {
    fn drop(&mut self) {
      PROOF_ERROR_COLLECTOR.with(|collector| collector.replace(self.0.take()));
    }
  }
  let restore = Restore(PROOF_ERROR_COLLECTOR.with(|collector| {
    collector.replace(Some(ProofErrorCollector {
      owner: format!("{ns}/{def}"),
      ..ProofErrorCollector::default()
    }))
  }));
  let result = f();
  let collected = PROOF_ERROR_COLLECTOR.with(|collector| collector.borrow_mut().take().unwrap_or_default());
  drop(restore);
  (result, collected.errors)
}

fn proof_error_recovery_active() -> bool {
  REQUIRE_ASSERTION_PROOF.with(Cell::get)
    && PROOF_ERROR_COLLECTOR.with(|collector| {
      collector.borrow().as_ref().is_some_and(|collector| {
        !collector.hard_failure
          && builtins::meta::CURRENT_COMPILING_DEF.with(|current| current.borrow().as_deref() == Some(collector.owner.as_str()))
      })
    })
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
  if scope_types.has_refinements() && !condition_evidence::preserves_locals(&processed, scope_types) {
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
  let expressions_before = SOURCE_EXPRESSION_TRACE.with(|trace| trace.borrow().as_ref().map(|trace| trace.expressions.len()));
  let usages_before = RESOLVED_SOURCE_USAGE_TRACE.with(|trace| trace.borrow().as_ref().map(Vec::len));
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
    SOURCE_EXPRESSION_TRACE.with(|trace| {
      if let Some(trace) = trace.borrow_mut().as_mut() {
        trace.expressions.truncate(len);
      }
    });
  }
  if let Some(len) = usages_before {
    RESOLVED_SOURCE_USAGE_TRACE.with(|trace| {
      if let Some(trace) = trace.borrow_mut().as_mut() {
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
  PROOF_ERROR_COLLECTOR.with(|collector| {
    let mut collector = collector.borrow_mut();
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
          if def_part.as_ref() == "tag-match" && ns_alias.as_ref() == calcit::CORE_NS {
            Err(removed_tag_match_error(expr, call_stack))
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
              if (codegen::codegen_mode() && !non_js_target) || file_ns == calcit::CORE_NS {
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
                  .with_code("E_JS_FFI_NATIVE_UNSUPPORTED"),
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
                .with_code("E_UNKNOWN_NAMESPACE"),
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
                if (codegen::codegen_mode() && !non_js_target) || file_ns == calcit::CORE_NS {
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
                  .with_code("E_JS_FFI_NATIVE_UNSUPPORTED"),
                );
              }
              return Err(
                CalcitErr::use_msg_stack_location(
                  CalcitErrKind::Var,
                  format!("unknown JS FFI helper `{def}` in namespace `calcit.js`"),
                  call_stack,
                  expr.get_location(),
                )
                .with_code("E_UNKNOWN_NAMESPACE"),
              );
            }
            if target_ns.as_ref() == calcit::CORE_NS && def_part.as_ref() == "tag-match" {
              return Err(removed_tag_match_error(expr, call_stack));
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
              .with_code("E_UNKNOWN_NAMESPACE"),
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
                .with_code("E_SYNTAX_PARSE")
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
                if target_ns.as_ref() == calcit::CORE_NS && def.as_ref() == "tag-match" {
                  return Err(removed_tag_match_error(expr, call_stack));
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
                  if def.as_ref() == "tag-match" {
                    return Err(removed_tag_match_error(expr, call_stack));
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
      if let Calcit::Import(CalcitImport { ns, def, .. }) = &resolved
        && ns.as_ref() == calcit::CORE_NS
        && def.as_ref() == "nil->option"
      {
        migration_checks::note_legacy_migration_core_call(
          ns.as_ref(),
          def.as_ref(),
          symbol_location
            .clone()
            .or_else(|| find_preferred_macro_location(call_stack))
            .or_else(|| Some(NodeLocation::new(file_ns.into(), info.at_def.to_owned(), Arc::new(vec![])))),
          file_ns,
        );
      }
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
        let source_location = SOURCE_EXPRESSION_TRACE.with(|trace| {
          let trace = trace.borrow();
          let trace = trace.as_ref()?;
          trace.reader_locations.get(&(Arc::as_ptr(xs) as usize)).cloned().or_else(|| {
            matches!(xs.first(), Some(Calcit::Symbol { .. } | Calcit::Import { .. } | Calcit::Method(..)))
              .then(|| derive_list_call_expr_location(xs))
              .flatten()
          })
        });
        if let Some(location) = source_location {
          let inferred_type = resolve_type_value(&processed, scope_types);
          SOURCE_EXPRESSION_TRACE.with(|trace| {
            if let Some(trace) = trace.borrow_mut().as_mut() {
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
    Calcit::Import(CalcitImport { ns, def, .. }) => {
      let current_def = current_compiling_def_name(file_ns);
      if ns.as_ref() == calcit::CORE_NS && def.as_ref() == "nil->option" {
        let location = expr
          .get_location()
          .or_else(|| find_preferred_macro_location(call_stack))
          .or_else(|| Some(NodeLocation::new(file_ns.into(), current_def.clone(), Arc::new(vec![]))));
        migration_checks::note_legacy_migration_core_call(ns.as_ref(), def.as_ref(), location, file_ns);
      }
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
        "E_UNEXPECTED_PREPROCESS_DATA",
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

fn removed_tag_match_error(expr: &Calcit, call_stack: &CallStackList) -> CalcitErr {
  CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Syntax,
    "`tag-match` was removed from the Calcit 0.14.16 surface; use native `match`. For existing source, run Calcit 0.14.15 `calcit fix --rule tag-match-to-match-v1` before upgrading to 0.14.16 or later",
    "E_REMOVED_TAG_MATCH",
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
          "E_SPREAD_TYPE_MISMATCH",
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
        "E_SPREAD_TYPE_MISMATCH",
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

// Keep contextual signature temporaries off the ordinary recursive call path.
#[inline(never)]
fn preprocess_immediate_call_context(
  xs: &CalcitList,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &mut ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Option<(Calcit, CalcitList)>, CalcitErr> {
  let head = &xs[0];
  let bound = match head {
    Calcit::Symbol { sym, .. } => {
      let Some(index) = deferred_let_lambda_index(sym, scope_types) else {
        return Ok(None);
      };
      let matches_call = DEFERRED_LET_LAMBDAS.with(|stack| {
        let entry = &stack.borrow()[index];
        entry.direct_call && entry.lambda.arity == xs.len() - 1
      });
      if !matches_call || matches!(xs.get(1), Some(Calcit::Method(..))) {
        return Ok(None);
      }
      Some(sym)
    }
    Calcit::List(definition) => {
      let Some(definition_head) = definition.first() else {
        return Ok(None);
      };
      if !(matches!(definition_head, Calcit::Syntax(CalcitSyntax::Defn, _))
        || matches!(definition_head, Calcit::Symbol { sym, .. } if matches!(sym.as_ref(), "fn" | "defn")))
      {
        return Ok(None);
      }
      let index = if matches!(definition_head, Calcit::Symbol { sym, .. } if sym.as_ref() == "fn") {
        1
      } else {
        2
      };
      let Some(Calcit::List(parameters)) = definition.get(index) else {
        return Ok(None);
      };
      if parameters.len() != xs.len() - 1
        || !parameters.iter().all(|parameter| {
          matches!(parameter, Calcit::Local(_)) || matches!(parameter, Calcit::Symbol { sym, .. } if !matches!(sym.as_ref(), "&" | "?"))
        })
      {
        return Ok(None);
      }
      let resolved_head = preprocess_expr(definition_head, scope_defs, scope_types, file_ns, check_warnings, call_stack)?;
      if !(matches!(resolved_head, Calcit::Syntax(CalcitSyntax::Defn, _))
        || matches!(&resolved_head, Calcit::Import(import) if import.ns.as_ref() == calcit::CORE_NS && import.def.as_ref() == "fn"))
      {
        return Ok(None);
      }
      None
    }
    _ => return Ok(None),
  };
  if xs.iter().skip(1).any(|arg| {
    matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) || matches!(arg, Calcit::Symbol { sym, .. } if sym.as_ref() == "&")
  }) {
    return Ok(None);
  }
  let mut processed_args = Vec::new();
  let mut input_types = Vec::new();
  for arg in xs.iter().skip(1) {
    let processed = preprocess_expr(arg, scope_defs, scope_types, file_ns, check_warnings, call_stack)?;
    input_types.push(resolve_type_value(&processed, scope_types).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone()));
    processed_args.push(processed);
  }
  let context = positional_lambda_context(input_types);
  let _context = if let Some(sym) = bound {
    // Keep both the body location and the call that supplied its input evidence.
    let start = check_warnings.borrow().len();
    let resolution = resolve_deferred_let_lambda(sym, scope_types, Some(context), file_ns, check_warnings, call_stack);
    let note = || let_lambda_call_note(sym, derive_list_call_expr_location(xs));
    for warning in check_warnings.borrow_mut().iter_mut().skip(start) {
      if reports_let_lambda_recheck(warning.code()) {
        warning.append_message(&note());
      }
    }
    resolution.map_err(|mut error| {
      if reports_let_lambda_recheck(error.code.as_deref()) {
        error.msg.push_str(&note());
      }
      error
    })?;
    None
  } else {
    Some(offer_callback(Some(context)))
  };
  let processed_head = preprocess_expr(head, scope_defs, scope_types, file_ns, check_warnings, call_stack)?;
  Ok(Some((processed_head, CalcitList::from(processed_args.as_slice()))))
}

fn positional_lambda_context(arg_types: Vec<Arc<CalcitTypeAnnotation>>) -> ExpectedFunctionContext {
  let signature = Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    arg_types,
    runtime_arity: None,
    return_type: calcit::DYNAMIC_TYPE.clone(),
    rest_type: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    fn_kind: SchemaKind::Fn,
    features: Arc::new(HashSet::new()),
  });
  ExpectedFunctionContext {
    signature,
    member_inputs: false,
    immediate: true,
    callee_owned_generics: Arc::from([]),
    offered_return: None,
    check_return: false,
  }
}

/// Raw macro output and the evidence needed to validate and commit it later.
/// Cache entries are committed only after preprocessing and result validation.
struct EvaluatedMacroExpansion {
  code: Calcit,
  recur_inputs: Vec<Vec<Calcit>>,
  type_bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  cache_miss: Option<runner::macro_cache::CacheMiss>,
  evaluator_gensym_end: Option<usize>,
}

/// Evaluate a macro once without selecting methods in its expansion.
/// The caller retains the macro stack and validates the resulting core code.
fn evaluate_macro_expansion(
  info: &CalcitMacro,
  macro_id: &Arc<str>,
  macro_name: &str,
  args: &CalcitList,
  mut type_bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  ctx: &PreprocessContext,
) -> Result<EvaluatedMacroExpansion, CalcitErr> {
  let mut current_values = args.to_vec();
  let mut body_scope = CalcitScope::default();
  let frame_checkpoint = body_scope.frame_checkpoint();
  let mut cache_lookup = Some(runner::macro_cache::lookup(
    macro_name,
    macro_id,
    info.signature.as_ref(),
    info.body.as_ref(),
    &current_values,
    ctx.call_location.as_ref(),
    ctx.file_ns,
  ));
  match cache_lookup.as_ref().expect("macro cache lookup") {
    runner::macro_cache::CacheLookup::Hit { .. } => runner::macro_metrics::record_cache_hit(macro_name),
    runner::macro_cache::CacheLookup::Miss { reason, .. } => {
      runner::macro_metrics::record_cache_miss(macro_name, reason, *reason != "cold-call-site")
    }
    runner::macro_cache::CacheLookup::Bypass(reason) => runner::macro_metrics::record_cache_bypass(macro_name, reason),
  }
  let mut cache_miss = None;
  let mut evaluator_gensym_end = None;
  let mut recur_inputs = vec![];
  loop {
    body_scope.restore_frame(frame_checkpoint);
    runner::bind_marked_args(&mut body_scope, &info.args, &current_values, ctx.call_stack)?;
    let code = match cache_lookup.take() {
      Some(runner::macro_cache::CacheLookup::Hit {
        code,
        recur_inputs: cached_inputs,
      }) => {
        for inputs in &cached_inputs {
          type_bindings = validate_macro_call_inputs(
            info.def_ns.as_ref(),
            info.name.as_ref(),
            info.signature.as_ref(),
            &CalcitList::from(inputs.as_slice()),
            ctx.scope_types,
            ctx.call_stack,
            ctx.call_location.clone(),
          )?;
        }
        recur_inputs = cached_inputs;
        code
      }
      lookup => {
        if let Some(runner::macro_cache::CacheLookup::Miss { token, .. }) = lookup {
          cache_miss = Some(token);
        }
        let evaluator_timer = runner::macro_metrics::PhaseTimer::start(macro_name, runner::macro_metrics::MacroMetricPhase::Evaluator);
        let evaluate_body = || {
          with_assertion_proof_policy(false, || {
            runner::evaluate_lines(&info.body.to_vec(), &body_scope, ctx.file_ns, ctx.call_stack)
          })
        };
        let macro_call_location =
          preferred_source_call_location(ctx.call_location.clone(), ctx.call_stack).or_else(|| ctx.call_location.clone());
        let evaluated = runner::macro_capability::with_compile_time_macro_context(
          Arc::from(macro_name),
          info.signature.capabilities.clone(),
          macro_call_location,
          evaluate_body,
        )?;
        evaluator_gensym_end = Some(builtins::meta::current_gensym_index(ctx.file_ns));
        drop(evaluator_timer);
        evaluated
      }
    };
    match code {
      Calcit::Recur(values) => {
        recur_inputs.push(values.clone());
        current_values = values;
        type_bindings = validate_macro_call_inputs(
          info.def_ns.as_ref(),
          info.name.as_ref(),
          info.signature.as_ref(),
          &CalcitList::from(current_values.as_slice()),
          ctx.scope_types,
          ctx.call_stack,
          ctx.call_location.clone(),
        )?;
      }
      code => {
        return Ok(EvaluatedMacroExpansion {
          code,
          recur_inputs,
          type_bindings,
          cache_miss,
          evaluator_gensym_end,
        });
      }
    }
  }
}

/// Keep macro-evaluation temporaries off the recursive ordinary-call path.
#[inline(never)]
fn preprocess_macro_call(
  info: &Arc<CalcitMacro>,
  macro_id: &Arc<str>,
  source: &Arc<CalcitList>,
  args: &CalcitList,
  def_name: &str,
  ctx: PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  process_macro_source(info, macro_id, source, args, def_name, ctx, MacroSourcePhase::Check)
}

enum MacroSourcePhase<'a> {
  Prepare(&'a mut recursive_inputs::Constraints),
  Check,
}

impl MacroSourcePhase<'_> {
  fn process(&mut self, code: &Calcit, ctx: PreprocessContext) -> Result<Calcit, CalcitErr> {
    // A macro in a typed position hands the offer to its expansion.
    let expected = match self {
      Self::Prepare(_) => None,
      Self::Check => tail_context::take_for_current(),
    };
    self.process_expected(code, ctx, expected)
  }

  /// Process `code` as the form that produces the enclosing form's value,
  /// such as a `match` branch body.
  fn process_expected(
    &mut self,
    code: &Calcit,
    ctx: PreprocessContext,
    expected: Option<tail_context::Expected>,
  ) -> Result<Calcit, CalcitErr> {
    match self {
      Self::Prepare(constraints) => recursive_inputs::prepare_expression(code, ctx, constraints),
      Self::Check => {
        let _tail = tail_context::TailScope::offer(expected);
        preprocess_expr(
          code,
          ctx.scope_defs,
          ctx.scope_types,
          ctx.file_ns,
          ctx.check_warnings,
          ctx.call_stack,
        )
      }
    }
  }
}

#[inline(never)]
fn process_macro_source(
  info: &Arc<CalcitMacro>,
  macro_id: &Arc<str>,
  source: &Arc<CalcitList>,
  args: &CalcitList,
  def_name: &str,
  ctx: PreprocessContext,
  mut phase: MacroSourcePhase,
) -> Result<Calcit, CalcitErr> {
  let (replay_scope, retained) = source_replay::Scope::enter_macro(source, macro_id, info);
  let definition = retained
    .as_ref()
    .map(|retained| retained.definition.clone())
    .unwrap_or_else(|| info.clone());
  let info = definition.as_ref();
  let macro_name = format!("{}/{}", info.def_ns, info.name);
  let is_user_macro = !calcit::is_bundled_core_ns(info.def_ns.as_ref());
  let macro_call_site = ctx
    .call_location
    .clone()
    .or_else(|| derive_list_call_expr_location(source))
    .or_else(|| preferred_source_call_location(None, ctx.call_stack));
  if retained.is_none() {
    runner::macro_metrics::record_expansion(&macro_name, info.signature.as_ref());
  }
  let mut macro_type_bindings = validate_macro_call_inputs(
    info.def_ns.as_ref(),
    info.name.as_ref(),
    info.signature.as_ref(),
    args,
    ctx.scope_types,
    ctx.call_stack,
    macro_call_site.clone(),
  )?;
  validate_macro_args_arity(
    info.def_ns.as_ref(),
    info.name.as_ref(),
    info.args.as_ref(),
    args,
    ctx.call_stack,
    macro_call_site.clone(),
  )?;

  reject_legacy_trait_method_tag_syntax(info, args, ctx.file_ns, def_name, ctx.call_stack)?;
  // External-object traits are host handle types, so their members name the
  // trait itself as the receiver; they keep that shape.
  if info.def_ns.as_ref() == calcit::CORE_NS
    && info.name.as_ref() == "deftrait"
    && !macro_name_is_external_object(info, ctx.file_ns, def_name)
    && !args.iter().any(|item| matches!(item, Calcit::Tag(tag) if tag.ref_str() == "ffi"))
  {
    trait_type_names::check_deftrait_self_contract(args, ctx.file_ns, ctx.call_stack)?;
  }
  if info.def_ns.as_ref() == calcit::CORE_NS && info.name.as_ref() == "deftype" {
    let body = match args.get(1) {
      Some(Calcit::List(clause)) if matches!(clause.first(), Some(Calcit::Tag(tag)) if tag.ref_str() == "generics") => args.get(2),
      other => other,
    };
    if let Some(body) = body {
      special_forms::reject_retired_any_type_form(
        body,
        "deftype",
        ctx.call_stack,
        body.get_location().or_else(|| ctx.call_location.clone()),
      )?;
      special_forms::reject_forbidden_nil_type_form(
        body,
        "deftype",
        ctx.file_ns,
        ctx.call_stack,
        body.get_location().or_else(|| ctx.call_location.clone()),
      )?;
    }
  }
  if info.def_ns.as_ref() == calcit::CORE_NS && info.name.as_ref() == "defimpl" && !calcit::is_bundled_core_ns(ctx.file_ns) {
    reject_legacy_defimpl_name(
      args,
      ctx.scope_defs,
      ctx.scope_types,
      ctx.file_ns,
      ctx.call_stack,
      ctx.call_location.clone(),
    )?;
  }
  reject_cond_without_default(info, args, ctx.call_location.clone(), ctx.call_stack)?;

  let code = Calcit::List(source.clone());
  let next_stack = ctx.call_stack.extend_owned(
    Arc::clone(&info.def_ns),
    Arc::clone(&info.name),
    StackKind::Macro,
    code,
    args.to_vec(),
  );

  let native_lowered = if let Some(retained) = retained.as_ref().filter(|retained| retained.native_lowered) {
    Some(retained.code.clone())
  } else if retained.is_none() && native_macros::is_bundled_core_macro(info) {
    native_macros::try_lower_core_macro(info.name.as_ref(), args, ctx.file_ns)
  } else {
    None
  };
  if let Some(lowered) = native_lowered {
    if retained.is_none() {
      replay_scope.retain_native_expansion(&lowered);
      runner::macro_metrics::record_native_fast_path(&macro_name);
    }
    let _post_preprocess_timer =
      runner::macro_metrics::PhaseTimer::start(&macro_name, runner::macro_metrics::MacroMetricPhase::PostPreprocess);
    let processed = phase
      .process(
        &lowered,
        PreprocessContext {
          scope_defs: ctx.scope_defs,
          scope_types: ctx.scope_types,
          file_ns: ctx.file_ns,
          check_warnings: ctx.check_warnings,
          call_stack: &next_stack,
          call_location: ctx.call_location.clone(),
        },
      )
      .map_err(|mut error| {
        if error.location.is_none()
          && let Some(site) = ctx.call_location.clone().or_else(|| derive_list_call_expr_location(source))
        {
          error.location = Some(Arc::new(site));
        }
        error
      })?;
    if matches!(phase, MacroSourcePhase::Check) {
      validate_macro_expansion_result(
        info.name.as_ref(),
        info.signature.as_ref(),
        (&lowered, &processed),
        ctx.scope_types,
        macro_type_bindings,
        &next_stack,
        ctx.call_location,
      )?;
    }
    return Ok(processed);
  }

  let expansion = if let Some(retained) = retained {
    for inputs in &retained.recur_inputs {
      macro_type_bindings = validate_macro_call_inputs(
        info.def_ns.as_ref(),
        info.name.as_ref(),
        info.signature.as_ref(),
        &CalcitList::from(inputs.as_slice()),
        ctx.scope_types,
        &next_stack,
        ctx.call_location.clone(),
      )?;
    }
    EvaluatedMacroExpansion {
      code: retained.code,
      recur_inputs: retained.recur_inputs,
      type_bindings: macro_type_bindings,
      cache_miss: None,
      evaluator_gensym_end: None,
    }
  } else {
    evaluate_macro_expansion(
      info,
      macro_id,
      &macro_name,
      args,
      macro_type_bindings,
      &PreprocessContext {
        scope_defs: ctx.scope_defs,
        scope_types: ctx.scope_types,
        file_ns: ctx.file_ns,
        check_warnings: ctx.check_warnings,
        call_stack: &next_stack,
        call_location: macro_call_site.clone(),
      },
    )
    .map_err(|mut error| {
      attach_macro_provenance_to_error(&mut error, &macro_name, macro_call_site.as_ref(), is_user_macro);
      error
    })?
  };
  replay_scope.retain_expansion(&expansion.code, &expansion.recur_inputs);
  let local_cache_commit = replay_scope.retain_cache_commit(
    expansion
      .cache_miss
      .map(|token| (token, expansion.evaluator_gensym_end.expect("evaluated macro gensym boundary"))),
  );
  let _post_preprocess_timer =
    runner::macro_metrics::PhaseTimer::start(&macro_name, runner::macro_metrics::MacroMetricPhase::PostPreprocess);
  let defimpl_context = if matches!(phase, MacroSourcePhase::Check)
    && info.def_ns.as_ref() == calcit::CORE_NS
    && info.name.as_ref() == "defimpl"
    && !calcit::is_bundled_core_ns(ctx.file_ns)
  {
    resolve_defimpl_method_context(args, ctx.scope_defs, ctx.scope_types, ctx.file_ns)
  } else {
    None
  };
  let _defimpl_scope = defimpl_context.map(|context| DefimplContextScope::enter(Some(context)));
  let macro_expansion_before_type = if matches!(phase, MacroSourcePhase::Check) && post_lowering::enabled() {
    match &info.signature.expansion {
      MacroExpansionType::Expr(expected) => {
        let fixed_inputs = info.signature.required_inputs.len() + info.signature.optional_inputs.len();
        let tail_polymorphic_rest = is_tail_polymorphic_rest_input(&info.signature);
        let macro_generics: HashSet<&Arc<str>> = info.signature.generics.iter().collect();
        let mut matched_macro_vars: HashSet<Arc<str>> = expansion.type_bindings.keys().cloned().collect();
        for (idx, arg) in args.iter().enumerate() {
          if tail_polymorphic_rest && idx >= fixed_inputs && idx + 1 < args.len() {
            continue;
          }
          if let Some(MacroSyntaxType::Expr(param)) = macro_input_contract(&info.signature, idx)
            && infer_type_from_expr(arg, ctx.scope_types).is_some_and(|ty| !matches!(ty.as_ref(), CalcitTypeAnnotation::Dynamic))
          {
            for v in info.signature.generics.iter() {
              if param.any_component(|item| matches!(item, CalcitTypeAnnotation::TypeVar(name) if name == v)) {
                matched_macro_vars.insert(v.clone());
              }
            }
          }
        }
        let has_unbound_macro_var = expected.any_component(|annotation| {
          matches!(annotation, CalcitTypeAnnotation::TypeVar(name) if macro_generics.contains(name) && !matched_macro_vars.contains(name))
        });
        let resolved_expected = expected.substitute_type_vars(&expansion.type_bindings);
        let has_open_or_deferred_expr_input = args.iter().enumerate().any(|(idx, arg)| {
          if tail_polymorphic_rest && idx >= fixed_inputs && idx + 1 < args.len() {
            return false;
          }
          let Some(MacroSyntaxType::Expr(param)) = macro_input_contract(&info.signature, idx) else {
            return false;
          };
          if matches!(param.as_ref(), CalcitTypeAnnotation::Dynamic) {
            return false;
          }
          match infer_type_from_expr(arg, ctx.scope_types) {
            Some(actual) => {
              matches!(actual.as_ref(), CalcitTypeAnnotation::Dynamic)
                || (matches!(param.as_ref(), CalcitTypeAnnotation::Bool)
                  && core_condition_macro_defers_bool_input(info.def_ns.as_ref(), info.name.as_ref())
                  && !matches!(actual.as_ref(), CalcitTypeAnnotation::Bool))
            }
            None => true,
          }
        });
        if !matches!(resolved_expected.as_ref(), CalcitTypeAnnotation::Dynamic)
          && !has_unbound_macro_var
          && !has_open_or_deferred_expr_input
        {
          Some(resolved_expected)
        } else {
          None
        }
      }
      _ => None,
    }
  } else {
    None
  };
  let warnings_start = ctx.check_warnings.borrow().len();
  let processed_result = phase.process(
    &expansion.code,
    PreprocessContext {
      scope_defs: ctx.scope_defs,
      scope_types: ctx.scope_types,
      file_ns: ctx.file_ns,
      check_warnings: ctx.check_warnings,
      call_stack: &next_stack,
      call_location: ctx.call_location.clone(),
    },
  );
  if matches!(phase, MacroSourcePhase::Check) && is_user_macro {
    for warning in ctx.check_warnings.borrow_mut().iter_mut().skip(warnings_start) {
      attach_macro_provenance_to_warning(warning, &macro_name, macro_call_site.as_ref());
    }
  }
  let processed = match processed_result {
    Ok(processed) => processed,
    Err(mut error) => {
      attach_macro_provenance_to_error(&mut error, &macro_name, macro_call_site.as_ref(), is_user_macro);
      return Err(error);
    }
  };
  if let Some(before_type) = macro_expansion_before_type {
    post_lowering::record_rewrite_with_expected_type(
      post_lowering::RewriteOrigin::MacroExpansion,
      || Calcit::List(source.clone()),
      before_type,
      &processed,
      ctx.scope_types,
      ctx.call_location.clone(),
    );
  }
  validate_macro_expansion_result(
    info.name.as_ref(),
    info.signature.as_ref(),
    (&expansion.code, &processed),
    ctx.scope_types,
    expansion.type_bindings,
    &next_stack,
    macro_call_site.clone(),
  )
  .map_err(|mut error| {
    attach_macro_provenance_to_error(&mut error, &macro_name, macro_call_site.as_ref(), is_user_macro);
    error
  })?;
  if matches!(phase, MacroSourcePhase::Check)
    && let Some((token, gensym_end)) = replay_scope.take_cache_commit().or(local_cache_commit)
  {
    runner::macro_cache::store(token, &expansion.code, &expansion.recur_inputs, gensym_end);
  }
  Ok(processed)
}

fn format_macro_provenance_note(macro_name: &str, call_site: Option<&NodeLocation>) -> String {
  match call_site {
    Some(location) => format!(" (expanded from macro `{macro_name}` at {location})"),
    None => format!(" (expanded from macro `{macro_name}`)"),
  }
}

fn attach_macro_provenance_to_warning(warning: &mut LocatedWarning, macro_name: &str, call_site: Option<&NodeLocation>) {
  let marker = format!("expanded from macro `{macro_name}`");
  if !warning.message().contains(&marker) {
    warning.append_message(&format_macro_provenance_note(macro_name, call_site));
  }
}

fn attach_macro_provenance_to_error(error: &mut CalcitErr, macro_name: &str, call_site: Option<&NodeLocation>, is_user_macro: bool) {
  if error.location.is_none()
    && let Some(location) = call_site
  {
    error.location = Some(Arc::new(location.clone()));
  }
  if is_user_macro {
    let marker = format!("expanded from macro `{macro_name}`");
    if !error.msg.contains(&marker) {
      error.msg.push_str(&format_macro_provenance_note(macro_name, call_site));
    }
  }
}

#[cfg(test)]
mod tests;
