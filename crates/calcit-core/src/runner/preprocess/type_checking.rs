//! Type checking module.
//!
//! Implements the **checking direction** of bidirectional type checking:
//! given expected parameter types (from function/proc signatures),
//! validate that actual argument types conform.
//!
//! Key entry points:
//! - `check_proc_arg_types` — check built-in proc call arguments
//! - `check_core_fn_arg_types` — check core arithmetic fn arguments
//! - `check_local_fn_call_arg_types` — check local fn variable call arguments
//! - `check_user_fn_arg_types` — check user-defined fn call arguments
//! - `check_function_return_type` — check fn body return type vs declaration
//! - `detect_return_type_hint_from_processed_body` — extract hint-fn return type

use crate::calcit::NullableOrigin;
use crate::snapshot::SchemaSlotStep;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::checked_call_contract::{instantiate_fn_case_expected_types, resolve_checked_call_contract, select_fn_case};
use super::type_inference::{async_invocation_result, infer_struct_field_type, infer_unhinted_callback_signature};
use crate::calcit::type_annotation::{CallTypeProof, TypeBoundaryReason, TypeProof, free_type_variable_names};
use crate::calcit::union_def::UnionMemberKind;
use crate::calcit::{
  self, Calcit, CalcitErr, CalcitErrKind, CalcitFn, CalcitFnTypeAnnotation, CalcitGenericBound, CalcitList, CalcitLocal, CalcitProc,
  CalcitSyntax, CalcitTypeAnnotation, LocatedWarning, NodeLocation,
};
use crate::program;

use super::{
  ScopeTypes, check_enum_construction, gen_check_warning_code_at, gen_check_warning_code_at_with_types, resolve_type_value,
  tag_annotation,
};

// ---------------------------------------------------------------------------
// Unified arg-type checking loop
// ---------------------------------------------------------------------------

struct CheckContext<'a> {
  head_form: &'a Calcit,
  is_core_nth: bool,
  args: &'a CalcitList,
  expected_types: &'a [Arc<CalcitTypeAnnotation>],
  generics: &'a [Arc<str>],
  where_bounds: &'a [CalcitGenericBound],
  scope_types: &'a ScopeTypes,
  file_ns: &'a str,
  call_location: Option<NodeLocation>,
  warning_code: &'static str,
  check_warnings: &'a RefCell<Vec<LocatedWarning>>,
}

fn append_js_ffi_type_hint(mut message: String, expected_type: &CalcitTypeAnnotation, actual_type: &CalcitTypeAnnotation) -> String {
  if actual_type.host_target() == Some(crate::ffi_boundary::HostTarget::Js)
    && matches!(expected_type, CalcitTypeAnnotation::DynFn | CalcitTypeAnnotation::Fn(_))
  {
    message.push_str(
      "; for a JavaScript function value, first bind it to a local with `let`, then guard that local with `fn?`; guarding an import name directly does not narrow it. This proves only callable kind (open Fn), not parameter, return or async contracts",
    );
    if matches!(expected_type, CalcitTypeAnnotation::Fn(_)) {
      message.push_str("; this concrete signature still requires an accurately declared and tested typed FFI boundary");
    }
  } else if diagnostic_type_string(actual_type).contains(":js-object") {
    message.push_str(
      "; JS FFI values stay opaque after JsNullish checks, so validate/convert the value or use `unsafe-coerce` only at a trusted boundary",
    );
  }
  message
}

pub(super) fn diagnostic_type_string(annotation: &CalcitTypeAnnotation) -> String {
  match annotation {
    CalcitTypeAnnotation::List(_)
    | CalcitTypeAnnotation::Tuple(_)
    | CalcitTypeAnnotation::Map(_, _)
    | CalcitTypeAnnotation::Set(_)
    | CalcitTypeAnnotation::Ref(_, _) => annotation.describe(),
    _ => annotation.to_brief_string(),
  }
}

pub(crate) const LIST_APPLY_MIGRATION_HINT: &str = "\n  Migration: List.apply requires one shared input type T and one shared output type U across the function list. Normalize the input/functions to T -> U, or split heterogeneous transformations into separate calls.";

fn append_option_migration_hint(
  mut message: String,
  expected_type: &CalcitTypeAnnotation,
  actual_type: &CalcitTypeAnnotation,
) -> String {
  if actual_type.is_option_type() && !expected_type.is_option_type() {
    message.push_str(&format!(
      "; inferred type `{}` is an Option rather than its payload; use a matching typed `*-or` query helper when available or `.unwrap-or` for a safe default, or native `match` to handle both variants before passing it here",
      diagnostic_type_string(actual_type)
    ));
  }
  message
}

fn check_generic_trait_bounds(
  ctx: &CheckContext<'_>,
  bindings: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  call_loop_proof: Option<&CallTypeProof>,
  declared: Option<(&str, &Arc<CalcitTypeAnnotation>)>,
  has_arg_mismatch: bool,
) {
  let declared_from_head = declared
    .is_none()
    .then(|| match ctx.head_form {
      Calcit::Import(import) => Some((import.ns.as_ref(), program::lookup_def_schema(&import.ns, &import.def))),
      // `&trait-call` is only the dynamic dispatch transport; never let its
      // open transport schema shadow the selected trait method's contract.
      Calcit::Proc(proc) if !matches!(proc, CalcitProc::NativeTraitCall) => {
        Some((calcit::CORE_NS, program::lookup_def_schema(calcit::CORE_NS, proc.as_ref())))
      }
      Calcit::Proc(CalcitProc::NativeTraitCall) => None,
      _ => resolve_type_value(ctx.head_form, ctx.scope_types).map(|annotation| (ctx.file_ns, annotation)),
    })
    .flatten();
  let declared = declared.or_else(|| declared_from_head.as_ref().map(|(ns, schema)| (*ns, schema)));
  check_generic_trait_bounds_with_proof_and_declared(ctx, bindings, call_loop_proof, declared, has_arg_mismatch);
}

fn is_core_tuple_nth_call(fn_info: &CalcitFn, args: &CalcitList, scope_types: &ScopeTypes) -> bool {
  fn_info.def_ns.as_ref() == calcit::CORE_NS
    && fn_info.name.as_ref() == "nth"
    && args.first().and_then(|arg| resolve_type_value(arg, scope_types)).is_some_and(|ty| {
      let expanded = CalcitTypeAnnotation::expand_schema_alias(&super::checked_call_contract::resolve_bound_type_slot_chain(ty));
      matches!(expanded.as_ref(), CalcitTypeAnnotation::Tuple(_))
    })
}

pub(super) fn check_fn_where_bounds(
  head_form: &Calcit,
  fn_info: &CalcitFn,
  args: &CalcitList,
  bindings: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  scope_types: &ScopeTypes,
  call_info: &CallTypeCheckInfo<'_>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  // Tuple `nth` is a special indexed-slot form lowered directly to `&list:nth`
  // with literal bounds checking (`E_TUPLE_INDEX`), rather than `Sequence::nth`.
  if is_core_tuple_nth_call(fn_info, args, scope_types) {
    return;
  }
  let declared = program::lookup_def_schema(&fn_info.def_ns, &fn_info.name);
  let schema_fn = declared.resolve_to_fn();
  let selected_case = schema_fn
    .as_deref()
    .and_then(|fn_annot| select_fn_case(fn_annot, &fn_info.def_ns, args, scope_types));
  let expected_types = selected_case
    .as_deref()
    .map(|case| expected_types_with_rest(&case.arg_types, case.rest_type.as_ref()))
    .unwrap_or_else(|| expected_types_with_rest(&fn_info.arg_types, fn_info.rest_type.as_ref()));
  let generics = selected_case
    .as_deref()
    .map(|case| case.generics.as_slice())
    .unwrap_or_else(|| schema_fn.as_deref().map_or(fn_info.generics.as_slice(), |s| s.generics.as_slice()));
  let where_bounds = selected_case
    .as_deref()
    .map(|case| case.where_bounds.as_slice())
    .unwrap_or_else(|| {
      if fn_info.where_bounds.is_empty() {
        schema_fn
          .as_deref()
          .map_or(fn_info.where_bounds.as_slice(), |s| s.where_bounds.as_slice())
      } else {
        fn_info.where_bounds.as_slice()
      }
    });
  if where_bounds.is_empty() {
    return;
  }
  let ctx = CheckContext {
    head_form,
    is_core_nth: fn_info.def_ns.as_ref() == calcit::CORE_NS && fn_info.name.as_ref() == "nth",
    args,
    expected_types: expected_types.as_ref(),
    generics,
    where_bounds,
    scope_types,
    file_ns: call_info.file_ns,
    call_location: call_info.call_location.clone(),
    warning_code: "E_METHOD_ARG_TYPE_MISMATCH",
    check_warnings,
  };
  check_generic_trait_bounds_with_declared(&ctx, bindings, Some((&fn_info.def_ns, &declared)));
}

pub(super) fn check_enum_method_where_bounds(
  head_form: &Calcit,
  (schema_ns, declared, signature): (&str, &Arc<CalcitTypeAnnotation>, &CalcitFnTypeAnnotation),
  args: &CalcitList,
  bindings: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  scope_types: &ScopeTypes,
  call_info: &CallTypeCheckInfo<'_>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  if signature.where_bounds.is_empty() {
    return;
  }
  let ctx = CheckContext {
    head_form,
    is_core_nth: false,
    args,
    expected_types: &signature.arg_types,
    generics: &signature.generics,
    where_bounds: &signature.where_bounds,
    scope_types,
    file_ns: call_info.file_ns,
    call_location: call_info.call_location.clone(),
    warning_code: "E_METHOD_ARG_TYPE_MISMATCH",
    check_warnings,
  };
  check_generic_trait_bounds_with_declared(&ctx, bindings, Some((schema_ns, declared)));
}

fn never_at_type_var(actual: &CalcitTypeAnnotation, expected: &CalcitTypeAnnotation, target_var: &str) -> Option<bool> {
  let merge = |a: Option<bool>, b: Option<bool>| match (a, b) {
    (Some(false), _) | (_, Some(false)) => Some(false),
    (Some(true), _) | (_, Some(true)) => Some(true),
    (None, None) => None,
  };
  let merge_slices = |actuals: &[Arc<CalcitTypeAnnotation>], expecteds: &[Arc<CalcitTypeAnnotation>]| -> Option<bool> {
    if actuals.len() != expecteds.len() {
      return None;
    }
    let mut acc = None;
    for (a, e) in actuals.iter().zip(expecteds.iter()) {
      acc = merge(acc, never_at_type_var(a.as_ref(), e.as_ref(), target_var));
    }
    acc
  };
  match (actual, expected) {
    (a, CalcitTypeAnnotation::TypeVar(name)) if name.as_ref() == target_var => Some(matches!(a, CalcitTypeAnnotation::Never)),
    (CalcitTypeAnnotation::List(a), CalcitTypeAnnotation::List(e))
    | (CalcitTypeAnnotation::Set(a), CalcitTypeAnnotation::Set(e))
    | (CalcitTypeAnnotation::Ref(a, _), CalcitTypeAnnotation::Ref(e, _))
    | (CalcitTypeAnnotation::Nullable(a, _), CalcitTypeAnnotation::Nullable(e, _))
    | (CalcitTypeAnnotation::Variadic(a), CalcitTypeAnnotation::Variadic(e)) => never_at_type_var(a.as_ref(), e.as_ref(), target_var),
    (CalcitTypeAnnotation::Map(ak, av), CalcitTypeAnnotation::Map(ek, ev)) => merge(
      never_at_type_var(ak.as_ref(), ek.as_ref(), target_var),
      never_at_type_var(av.as_ref(), ev.as_ref(), target_var),
    ),
    (CalcitTypeAnnotation::Fn(a), CalcitTypeAnnotation::Fn(e)) => {
      let ret = never_at_type_var(a.return_type.as_ref(), e.return_type.as_ref(), target_var);
      let args = merge_slices(&a.arg_types, &e.arg_types);
      merge(ret, args)
    }
    (CalcitTypeAnnotation::Tuple(a), CalcitTypeAnnotation::Tuple(e))
    | (CalcitTypeAnnotation::TypeRef(_, a), CalcitTypeAnnotation::TypeRef(_, e))
    | (CalcitTypeAnnotation::Enum(_, a), CalcitTypeAnnotation::Enum(_, e))
    | (CalcitTypeAnnotation::Struct(_, a), CalcitTypeAnnotation::Struct(_, e)) => merge_slices(a, e),
    _ => None,
  }
}

fn bound_solely_by_never(
  args: &CalcitList,
  arg_types: &[Arc<CalcitTypeAnnotation>],
  rest_type: Option<&Arc<CalcitTypeAnnotation>>,
  scope_types: &ScopeTypes,
  target_var: &str,
) -> bool {
  let mut saw_never = false;
  for (idx, arg) in args.iter().enumerate() {
    let Some(expected) = arg_types.get(idx).or(rest_type) else {
      break;
    };
    let Some(actual) = resolve_type_value(arg, scope_types) else {
      return false;
    };
    match never_at_type_var(actual.as_ref(), expected.as_ref(), target_var) {
      Some(true) => saw_never = true,
      Some(false) => return false,
      None => {}
    }
  }
  saw_never
}

fn check_generic_trait_bounds_with_declared(
  ctx: &CheckContext<'_>,
  bindings: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  declared: Option<(&str, &Arc<CalcitTypeAnnotation>)>,
) {
  check_generic_trait_bounds_with_proof_and_declared(ctx, bindings, None, declared, false);
}

fn check_generic_trait_bounds_with_proof_and_declared(
  ctx: &CheckContext<'_>,
  bindings: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  call_loop_proof: Option<&CallTypeProof>,
  declared: Option<(&str, &Arc<CalcitTypeAnnotation>)>,
  has_arg_mismatch: bool,
) {
  // Tuple `nth` is a special indexed-slot form lowered directly to `&list:nth`
  // with literal bounds checking (`E_TUPLE_INDEX`), rather than `Sequence::nth`.
  let is_core_nth_head = ctx.is_core_nth
    || match ctx.head_form {
      Calcit::Import(import) => import.ns.as_ref() == calcit::CORE_NS && import.def.as_ref() == "nth",
      Calcit::Fn { info, .. } => info.def_ns.as_ref() == calcit::CORE_NS && info.name.as_ref() == "nth",
      _ => false,
    };
  if is_core_nth_head
    && ctx
      .args
      .first()
      .and_then(|arg| resolve_type_value(arg, ctx.scope_types))
      .is_some_and(|ty| {
        let expanded = CalcitTypeAnnotation::expand_schema_alias(&super::checked_call_contract::resolve_bound_type_slot_chain(ty));
        matches!(expanded.as_ref(), CalcitTypeAnnotation::Tuple(_))
      })
  {
    return;
  }
  let has_variadic = ctx
    .expected_types
    .iter()
    .any(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Variadic(_)));
  if !has_variadic && ctx.args.len() > ctx.expected_types.len() {
    return;
  }
  // Core specialization can replace a declared generic parameter with a
  // concrete receiver/callback contract. Recover bound evidence from the
  // declaration rather than treating that erased slot as an unknown input.
  let signature = declared.and_then(|(ns, annotation)| {
    let fn_annot = annotation.resolve_to_fn()?;
    Some(select_fn_case(fn_annot.as_ref(), ns, ctx.args, ctx.scope_types).unwrap_or(fn_annot))
  });
  // Argument substitutions and bound names must come from one contract.
  // A source callable's public quantifiers differ from its checked body IDs.
  let where_bounds = signature
    .as_ref()
    .map_or(ctx.where_bounds, |signature| signature.where_bounds.as_slice());
  if where_bounds.is_empty() {
    return;
  }
  let call_proof = signature.as_ref().map(|signature| {
    let parameters = expected_types_with_rest(&signature.arg_types, signature.rest_type.as_ref());
    let actual_types = ctx
      .args
      .iter()
      .map(|argument| resolve_type_value(argument, ctx.scope_types).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone()))
      .collect::<Vec<_>>();
    let mut proof = ctx.scope_types.call_type_proof(&signature.generics, &parameters, &actual_types);
    super::type_inference::prepare_generic_call_inputs(
      &mut proof,
      &signature.generics,
      &signature.arg_types,
      signature.rest_type.as_ref(),
      ctx
        .args
        .iter()
        .zip(&actual_types)
        .enumerate()
        .filter_map(|(index, (argument, actual))| {
          let expected = signature.arg_types.get(index).or(signature.rest_type.as_ref())?;
          Some((argument, actual.as_ref(), expected.as_ref()))
        }),
    );
    for (index, parameter) in parameters.iter().enumerate() {
      let (parameter, limit) = match parameter.as_ref() {
        CalcitTypeAnnotation::Variadic(inner) => (inner.as_ref(), usize::MAX),
        parameter => (parameter, 1),
      };
      for actual in actual_types.iter().skip(index).take(limit) {
        proof.prove(actual, parameter);
      }
    }
    proof
  });

  let expr_str = format!(
    "{} {}",
    ctx.head_form,
    ctx.args.iter().map(|a| format!("{a}")).collect::<Vec<_>>().join(" ")
  );

  for bound in where_bounds {
    // An unbound variable is not evidence for a required capability. This also
    // covers a caller/callee generic with the same spelling: compatibility can
    // accept that identity without producing a concrete binding.
    let variable = CalcitTypeAnnotation::TypeVar(bound.name.clone());
    let resolved_type = call_proof
      .as_ref()
      .or(call_loop_proof)
      .and_then(|proof| proof.result(&variable))
      .or_else(|| call_proof.is_none().then(|| bindings.get(&bound.name).cloned()).flatten())
      .or_else(|| {
        signature.as_ref().and_then(|sig| {
          bound_solely_by_never(ctx.args, &sig.arg_types, sig.rest_type.as_ref(), ctx.scope_types, &bound.name)
            .then(|| calcit::type_annotation::NEVER_TYPE.clone())
        })
      });
    // Skip cascading unbound-variable `:where` noise when an argument already failed proof
    // and prevented `CallTypeProof` from committing a binding for this type parameter.
    if has_arg_mismatch && resolved_type.is_none() {
      continue;
    }
    let actual_type = resolved_type.unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::TypeVar(bound.name.clone())));
    let required = bound.as_type_annotation();
    if ctx.scope_types.proves_trait_bound(actual_type.as_ref(), required.as_ref()) {
      continue;
    }

    let warning_location = ctx
      .call_location
      .clone()
      .or_else(|| ctx.args.first().and_then(Calcit::get_location));
    // #2611: a family bound asks for a named member, not a trait implementation.
    let family = bound
      .traits
      .iter()
      .find_map(|trait_def| crate::calcit::type_annotation::family_of_bound_trait(trait_def));
    let bound_text = match family {
      Some("AnyStruct") => {
        "family bound `AnyStruct`, which needs a named struct; decode or narrow the value to a concrete struct first".to_owned()
      }
      Some(family) => format!("family bound `{family}`, which needs a named enum; decode or narrow the value to a concrete enum first"),
      None => format!("trait bound `{}`", diagnostic_type_string(required.as_ref())),
    };
    gen_check_warning_code_at(
      format!(
        "[Error] call binds generic `'{}' to `{}`, but it does not satisfy {} at {}/{}\n  Expression: `{}`",
        crate::calcit::type_annotation::source_type_variable(&bound.name),
        diagnostic_type_string(actual_type.as_ref()),
        bound_text,
        ctx.file_ns,
        match ctx.head_form {
          Calcit::Import(import) => import.def.as_ref(),
          Calcit::Symbol { sym, .. } => sym.as_ref(),
          Calcit::Local(local) => local.sym.as_ref(),
          _ => "<call>",
        },
        expr_str
      ),
      "E_GENERIC_WHERE_BOUND_MISMATCH",
      ctx.file_ns,
      warning_location,
      ctx.check_warnings,
    );
  }
}

pub(crate) struct CallTypeCheckInfo<'a> {
  pub file_ns: &'a str,
  pub def_name: &'a str,
  pub call_location: Option<NodeLocation>,
}

/// Contracts for functions that invoke a callback, not functions that merely
/// accept a callable as stored data (for example a Struct field in `assoc`).
fn custom_collection_method_expected_types(
  fn_info: &CalcitFn,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  expected_types: &[Arc<CalcitTypeAnnotation>],
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  if fn_info.def_ns.as_ref() != calcit::CORE_NS || !matches!(fn_info.name.as_ref(), "includes?" | "filter") {
    return None;
  }
  if expected_types.len() < 2 || args.len() != 2 {
    return None;
  }
  let receiver = args.first()?;
  let receiver_type = resolve_type_value(receiver, scope_types)?;
  let expanded_receiver = CalcitTypeAnnotation::expand_value_type_aliases(&receiver_type);
  let arg_type = super::public_collection_method_arg_type(receiver, &expanded_receiver, fn_info.name.as_ref(), scope_types)?;
  let mut specialized = expected_types.to_vec();
  specialized[1] = arg_type;
  Some(specialized)
}

pub(super) fn specialize_core_callback_expected_types(
  fn_info: &CalcitFn,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  expected_types: &[Arc<CalcitTypeAnnotation>],
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  if fn_info.def_ns.as_ref() == calcit::CORE_NS
    && fn_info.name.as_ref() == "filter"
    && let Some(specialized) = custom_collection_method_expected_types(fn_info, args, scope_types, expected_types)
  {
    return Some(specialized);
  }
  let specialized = specialize_core_callback_expected_types_inner(fn_info, args, scope_types, expected_types)?;
  Some(carry_callback_slot_features(expected_types, specialized))
}

/// Arity for core functions whose receiver-specialized callback contracts
/// can be refreshed after earlier arguments are preprocessed.
pub(super) fn core_callback_refresh_arity(fn_info: &CalcitFn) -> Option<usize> {
  if fn_info.def_ns.as_ref() != calcit::CORE_NS {
    return None;
  }
  match fn_info.name.as_ref() {
    "filter" => Some(2),
    "fold" | "foldl" | "reduce" => Some(3),
    _ => None,
  }
}

fn specialize_core_callback_expected_types_inner(
  fn_info: &CalcitFn,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  expected_types: &[Arc<CalcitTypeAnnotation>],
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  if fn_info.def_ns.as_ref() != calcit::CORE_NS {
    return None;
  }
  match fn_info.name.as_ref() {
    "fold" | "foldl" | "reduce" => specialize_collection_fold_expected_types(args, scope_types, expected_types),
    _ => None,
  }
}

/// Reuse builtin callback relations for direct calls and resolved methods.
pub(super) fn specialize_proc_callback_expected_types(
  proc: CalcitProc,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  expected_types: &[Arc<CalcitTypeAnnotation>],
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  let specialized = specialize_proc_callback_expected_types_inner(proc, args, scope_types, expected_types)?;
  Some(carry_callback_slot_features(expected_types, specialized))
}

fn specialize_proc_callback_expected_types_inner(
  proc: CalcitProc,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  expected_types: &[Arc<CalcitTypeAnnotation>],
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  match proc {
    CalcitProc::Foldl | CalcitProc::NativeMapFoldKv | CalcitProc::NativeListFoldl | CalcitProc::NativeListFoldlShortcut => {
      specialize_collection_fold_expected_types(args, scope_types, expected_types)
    }
    CalcitProc::Sort | CalcitProc::NativeListSort => specialize_collection_sort_expected_types(args, scope_types, expected_types),
    _ => None,
  }
}

pub(super) fn specialize_core_expected_types(
  fn_info: &CalcitFn,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  expected_types: &[Arc<CalcitTypeAnnotation>],
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  if fn_info.def_ns.as_ref() == calcit::CORE_NS
    && let Some(specialized) = custom_collection_method_expected_types(fn_info, args, scope_types, expected_types)
  {
    return Some(specialized);
  }
  let specialized = specialize_core_expected_types_inner(fn_info, args, scope_types, expected_types)?;
  Some(carry_callback_slot_features(expected_types, specialized))
}

/// Call-site contracts rebuild callback slot types from their parts, which
/// drops the schema's `:features`; copy them back so a `:pass` slot keeps
/// accepting effectful callbacks (#2726).
pub(super) fn carry_callback_slot_features(
  declared: &[Arc<CalcitTypeAnnotation>],
  specialized: Vec<Arc<CalcitTypeAnnotation>>,
) -> Vec<Arc<CalcitTypeAnnotation>> {
  specialized
    .into_iter()
    .enumerate()
    .map(|(idx, slot)| {
      // A bare `Fn` or `Dynamic` slot accepts any callable; once a contract
      // narrows it to a typed callback it keeps accepting any effect, like a
      // `:pass` slot.
      let features = match declared.get(idx).map(|item| item.as_ref()) {
        Some(CalcitTypeAnnotation::DynFn | CalcitTypeAnnotation::Dynamic) => {
          Arc::new(HashSet::from([cirru_edn::EdnTag::from(crate::calcit::PASS_EFFECTS_FEATURE)]))
        }
        Some(item) => match item.resolve_to_fn() {
          Some(declared_fn) if !declared_fn.features.is_empty() => declared_fn.features.clone(),
          _ => return slot,
        },
        None => return slot,
      };
      match slot.as_ref() {
        CalcitTypeAnnotation::Fn(signature) if signature.features.is_empty() => {
          let mut signature = signature.as_ref().clone();
          signature.features = features;
          Arc::new(CalcitTypeAnnotation::Fn(Arc::new(signature)))
        }
        _ => slot,
      }
    })
    .collect()
}

fn specialize_core_expected_types_inner(
  fn_info: &CalcitFn,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  expected_types: &[Arc<CalcitTypeAnnotation>],
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  if fn_info.def_ns.as_ref() == calcit::CORE_NS {
    if let Some(contract) = resolve_checked_call_contract(&fn_info.def_ns, &fn_info.name, args, scope_types) {
      return contract.expected_types;
    }
    if let Some(expected) = specialize_core_callback_expected_types(fn_info, args, scope_types, expected_types) {
      return Some(expected);
    }
  }
  if let CalcitTypeAnnotation::Fn(schema_fn) = program::lookup_def_schema(&fn_info.def_ns, &fn_info.name).as_ref()
    && !schema_fn.cases.is_empty()
    && let Some(case) = select_fn_case(schema_fn, &fn_info.def_ns, args, scope_types)
    && let Some(instantiated) = instantiate_fn_case_expected_types(&case, &fn_info.def_ns, args, scope_types)
  {
    return Some(instantiated);
  }
  if fn_info.def_ns.as_ref() != calcit::CORE_NS {
    return None;
  }
  if fn_info.name.as_ref() == "nil->option" {
    // The public schema takes any `T`; at a call site the argument may also
    // be an inferred nil join of `T`, but never a JavaScript `JsNullish<T>`,
    // which needs `js-present?` or `js-nullish->option` instead.
    return expected_types
      .first()
      .map(|item| vec![Arc::new(CalcitTypeAnnotation::Nullable(item.clone(), NullableOrigin::Inferred))]);
  }
  let required_arity = match fn_info.name.as_ref() {
    "contains?" => 2,
    "assoc" | "update" => 3,
    _ => return None,
  };
  if expected_types.len() < required_arity || args.len() < required_arity {
    return None;
  }
  let receiver = args.first()?;
  let receiver_type = resolve_type_value(receiver, scope_types)?;
  let expanded_receiver = CalcitTypeAnnotation::expand_value_type_aliases(&receiver_type);

  match fn_info.name.as_ref() {
    "contains?" => {
      let mut specialized = expected_types.to_vec();
      specialized[1] = super::public_contains_key_type(receiver, &expanded_receiver, scope_types)?;
      Some(specialized)
    }
    "assoc" => specialize_assoc_expected_types(args, expanded_receiver.as_ref(), scope_types, expected_types),
    "update" => specialize_update_expected_types(args, expanded_receiver.as_ref(), scope_types, expected_types),
    _ => None,
  }
}

/// Keep accumulator evidence independent of an explicitly open receiver.
/// An open member stays Dynamic; reducer result proof remains a separate obligation.
pub(super) fn specialize_collection_fold_expected_types(
  args: &CalcitList,
  scope_types: &ScopeTypes,
  expected_types: &[Arc<CalcitTypeAnnotation>],
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  if expected_types.len() < 3 || args.len() < 3 {
    return None;
  }
  let receiver_type = resolve_type_value(args.first()?, scope_types)?;
  let shortcut = expected_types.len() == 4;
  if shortcut
    && matches!(expected_types[0].as_ref(), CalcitTypeAnnotation::List(_))
    && matches!(receiver_type.as_ref(), CalcitTypeAnnotation::Map(..) | CalcitTypeAnnotation::Set(_))
  {
    return None;
  }
  let separate_key_value = !shortcut
    && expected_types[2]
      .resolve_to_nonoptional_fn()
      .is_some_and(|callback| callback.arg_types.len() == 3);
  let callback = resolve_type_value(args.get(if shortcut { 3 } else { 2 })?, scope_types)
    .and_then(|annotation| annotation.resolve_to_nonoptional_fn());
  let member_types = match receiver_type.as_ref() {
    CalcitTypeAnnotation::Map(key, value) if separate_key_value => vec![key.clone(), value.clone()],
    CalcitTypeAnnotation::List(item_type) | CalcitTypeAnnotation::Set(item_type)
      if !separate_key_value && !super::checked_call_contract::is_syntax_member(item_type) =>
    {
      vec![item_type.clone()]
    }
    CalcitTypeAnnotation::Map(key, value) if !shortcut => {
      // Runtime pairs are Lists. Preserve callbacks that explicitly consume
      // that open representation, while inferring exact slots for new code.
      let pair = callback
        .as_ref()
        .and_then(|signature| signature.arg_types.get(1))
        .map(CalcitTypeAnnotation::expand_schema_alias)
        .filter(|parameter| {
          matches!(parameter.as_ref(), CalcitTypeAnnotation::List(item) if matches!(item.as_ref(), CalcitTypeAnnotation::Dynamic))
        })
        .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![key.clone(), value.clone()]))));
      vec![pair]
    }
    CalcitTypeAnnotation::Map(_, _) => vec![Arc::new(CalcitTypeAnnotation::List(crate::calcit::DYNAMIC_TYPE.clone()))],
    CalcitTypeAnnotation::Dynamic if !separate_key_value => vec![crate::calcit::DYNAMIC_TYPE.clone()],
    _ => return None,
  };
  let initial = args.get(1)?;
  let mut accumulator_type = resolve_type_value(initial, scope_types)?;
  if let Some(callback) = callback
    && let Some(parameter) = callback.arg_types.first().or(callback.rest_type.as_ref())
    && (super::empty_container_has_no_type_evidence(initial, parameter)
      || super::type_inference::has_inferred_empty_slot(&accumulator_type))
  {
    // Infer the callback's inputs from the seed and actual collection members,
    // including a generic rest callback such as concat. Its declared output
    // never supplies evidence for its own accumulator input.
    let mut actual = vec![accumulator_type.clone()];
    actual.extend(member_types.iter().cloned());
    let mut expected = callback.arg_types.clone();
    expected.extend(callback.rest_type.iter().cloned());
    let mut proof = scope_types.call_type_proof(&callback.generics, &expected, &actual);
    let proven = actual.iter().enumerate().all(|(index, actual)| {
      callback
        .arg_types
        .get(index)
        .or(callback.rest_type.as_ref())
        .is_some_and(|expected| proof.prove(actual, expected).is_proven())
    });
    if proven
      && let Some(parameter) = proof.result(parameter)
      && accumulator_type.is_proven_for(&parameter)
    {
      accumulator_type = parameter;
    }
  }
  let mut specialized = expected_types.to_vec();
  specialized[0] = receiver_type;
  specialized[1] = accumulator_type.clone();
  if shortcut {
    specialized[2] = accumulator_type.clone();
  }
  let mut callback_inputs = vec![accumulator_type.clone()];
  callback_inputs.extend(member_types);
  specialized[if shortcut { 3 } else { 2 }] = Arc::new(CalcitTypeAnnotation::from_function_parts(
    callback_inputs,
    if shortcut {
      crate::calcit::DYNAMIC_TYPE.clone()
    } else {
      accumulator_type
    },
  ));
  Some(specialized)
}

pub(super) fn specialize_collection_sort_expected_types(
  args: &CalcitList,
  scope_types: &ScopeTypes,
  expected_types: &[Arc<CalcitTypeAnnotation>],
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  if expected_types.len() < 2 || args.len() < 2 {
    return None;
  }
  let receiver_type = resolve_type_value(args.first()?, scope_types)?;
  let CalcitTypeAnnotation::List(item_type) = receiver_type.as_ref() else {
    return None;
  };
  let mut specialized = expected_types.to_vec();
  specialized[0] = receiver_type.clone();
  if super::checked_call_contract::is_syntax_member(item_type) {
    specialized[1] = Arc::new(CalcitTypeAnnotation::DynFn);
    return Some(specialized);
  }
  specialized[1] = Arc::new(CalcitTypeAnnotation::from_function_parts(
    vec![item_type.clone(), item_type.clone()],
    Arc::new(CalcitTypeAnnotation::Number),
  ));
  Some(specialized)
}

fn specialize_core_rest_type(fn_info: &CalcitFn, args: &CalcitList, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  if fn_info.def_ns.as_ref() != calcit::CORE_NS || fn_info.name.as_ref() != "dissoc" || args.len() < 2 {
    return None;
  }

  let receiver_type = CalcitTypeAnnotation::expand_value_type_aliases(&resolve_type_value(args.first()?, scope_types)?);
  match receiver_type.as_ref() {
    CalcitTypeAnnotation::List(_) => Some(Arc::new(CalcitTypeAnnotation::Number)),
    CalcitTypeAnnotation::Tuple(slots) if CalcitTypeAnnotation::homogeneous_tuple_item(slots).is_some() => {
      Some(Arc::new(CalcitTypeAnnotation::Number))
    }
    CalcitTypeAnnotation::Map(key_type, _) => Some(key_type.clone()),
    _ => None,
  }
}

fn split_trailing_rest_type(
  arg_types: &[Arc<CalcitTypeAnnotation>],
) -> (&[Arc<CalcitTypeAnnotation>], Option<&Arc<CalcitTypeAnnotation>>) {
  match arg_types.last().map(Arc::as_ref) {
    Some(CalcitTypeAnnotation::Variadic(inner_type)) => (&arg_types[..arg_types.len() - 1], Some(inner_type)),
    _ => (arg_types, None),
  }
}

fn expected_types_with_rest<'a>(
  fixed_types: &'a [Arc<CalcitTypeAnnotation>],
  rest_type: Option<&Arc<CalcitTypeAnnotation>>,
) -> Cow<'a, [Arc<CalcitTypeAnnotation>]> {
  let Some(rest_type) = rest_type else {
    return Cow::Borrowed(fixed_types);
  };
  let mut expected_types = Vec::with_capacity(fixed_types.len() + 1);
  expected_types.extend_from_slice(fixed_types);
  expected_types.push(Arc::new(CalcitTypeAnnotation::Variadic(rest_type.clone())));
  Cow::Owned(expected_types)
}

fn specialize_assoc_expected_types(
  args: &CalcitList,
  receiver_type: &CalcitTypeAnnotation,
  scope_types: &ScopeTypes,
  expected_types: &[Arc<CalcitTypeAnnotation>],
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  let receiver = args.first()?;
  let mut specialized = expected_types.to_vec();
  match receiver_type {
    CalcitTypeAnnotation::List(item_type) => {
      specialized[1] = Arc::new(CalcitTypeAnnotation::Number);
      specialized[2] = item_type.clone();
    }
    CalcitTypeAnnotation::Tuple(slots) => {
      let item_type = CalcitTypeAnnotation::homogeneous_tuple_item(slots)?;
      specialized[1] = Arc::new(CalcitTypeAnnotation::Number);
      specialized[2] = item_type.clone();
    }
    CalcitTypeAnnotation::Map(key_type, value_type) => {
      // Empty Map slots carry no member constraint. Keep the callee generics
      // so the new key/value supply evidence instead of requiring Never.
      if !matches!(key_type.as_ref(), CalcitTypeAnnotation::Never) {
        specialized[1] = key_type.clone();
      }
      if !matches!(value_type.as_ref(), CalcitTypeAnnotation::Never) {
        specialized[2] = value_type.clone();
      }
    }
    CalcitTypeAnnotation::EnumValue(_) => {
      specialized[1] = Arc::new(CalcitTypeAnnotation::Number);
    }
    value if value.resolve_to_enum().is_some() => {
      specialized[1] = Arc::new(CalcitTypeAnnotation::Number);
    }
    value if is_direct_struct_receiver(value) => {
      let field_name = match args.get(1)? {
        Calcit::Tag(tag) => tag.ref_str(),
        Calcit::Str(text) => text.as_ref(),
        Calcit::Symbol { sym, .. } => sym.as_ref(),
        _ => return None,
      };
      specialized[2] = infer_struct_field_type(receiver, field_name, scope_types)?;
    }
    _ => return None,
  }
  Some(specialized)
}

pub(super) fn is_direct_struct_receiver(value: &CalcitTypeAnnotation) -> bool {
  matches!(value, CalcitTypeAnnotation::Struct(_, _) | CalcitTypeAnnotation::StructValue(_))
    || (matches!(value, CalcitTypeAnnotation::TypeRef(_, _)) && value.resolve_to_struct().is_some())
}

fn specialize_update_expected_types(
  args: &CalcitList,
  receiver_type: &CalcitTypeAnnotation,
  scope_types: &ScopeTypes,
  expected_types: &[Arc<CalcitTypeAnnotation>],
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  let receiver = args.first()?;
  let mut specialized = expected_types.to_vec();
  if matches!(receiver_type, CalcitTypeAnnotation::EnumValue(_) | CalcitTypeAnnotation::Enum(_, _))
    || receiver_type.resolve_to_enum().is_some()
  {
    specialized[1] = Arc::new(CalcitTypeAnnotation::Number);
    return Some(specialized);
  }
  let is_any_struct = receiver_type.open_family_name() == Some("AnyStruct");
  if !is_direct_struct_receiver(receiver_type) && !is_any_struct {
    return None;
  }
  // `calcit.core/update` requires a Tag field key on Struct receivers via `decode-map-as`.
  specialized[1] = Arc::new(CalcitTypeAnnotation::Tag);
  if is_direct_struct_receiver(receiver_type)
    && let Some(field_name) = match args.get(1) {
      Some(Calcit::Tag(tag)) => Some(tag.ref_str()),
      Some(Calcit::Str(text)) => Some(text.as_ref()),
      Some(Calcit::Symbol { sym, .. }) => Some(sym.as_ref()),
      _ => None,
    }
    && let Some(value_type) = infer_struct_field_type(receiver, field_name, scope_types)
  {
    specialized[2] = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![value_type.clone()], value_type));
  }
  Some(specialized)
}

impl<'a> CheckContext<'a> {
  fn emit_warning(
    &self,
    arg_idx: usize,
    expected_type: &CalcitTypeAnnotation,
    actual_type: &CalcitTypeAnnotation,
    make_warning: impl Fn(usize, &str, &str, String) -> String,
  ) {
    let expected_str = diagnostic_type_string(expected_type);
    let actual_str = diagnostic_type_string(actual_type);
    let expr_str = format!(
      "{} {}",
      self.head_form,
      self.args.iter().map(|a| format!("{a}")).collect::<Vec<_>>().join(" ")
    );
    let warning_location = self
      .args
      .get(arg_idx - 1)
      .and_then(Calcit::get_location)
      .or_else(|| self.call_location.clone());
    gen_check_warning_code_at_with_types(
      append_js_ffi_type_hint(
        append_option_migration_hint(
          make_warning(arg_idx, &expected_str, &actual_str, expr_str),
          expected_type,
          actual_type,
        ),
        expected_type,
        actual_type,
      ),
      self.warning_code,
      self.file_ns,
      warning_location,
      expected_str,
      actual_str,
      self.check_warnings,
    );
  }
}

/// Core loop shared by `check_user_fn_arg_types`, `check_local_fn_call_arg_types`,
/// and the proc checking path. Walks `(arg, expected_type)` pairs, resolves
/// actual types from `scope_types`, and emits warnings on mismatch.
///
/// `make_warning` is called with `(arg_index_1based, expected_brief, actual_brief, expr_str)`
/// and should return the full warning message string.
fn check_arg_types_loop<F>(ctx: CheckContext<'_>, make_warning: F)
where
  F: Fn(usize, &str, &str, String) -> String,
{
  check_arg_types_loop_with_declared(ctx, None, make_warning);
}

fn check_arg_types_loop_with_declared<F>(ctx: CheckContext<'_>, declared: Option<(&str, &Arc<CalcitTypeAnnotation>)>, make_warning: F)
where
  F: Fn(usize, &str, &str, String) -> String,
{
  let broad_slot_owner = super::broad_type_evidence::take_call_owner();
  let expanded_args;
  let expanded_types;
  let mut complete_arguments = true;
  let ctx = if ctx.args.iter().any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _))) {
    // Keep the original generic/trait context. Only argument shape changes
    // for checking; codegen still sees each original operand exactly once.
    let (arguments, expected_types) = match super::type_inference::expand_literal_call_arguments(ctx.args) {
      Ok(arguments) => (arguments, ctx.expected_types.to_vec()),
      Err(_) => {
        super::typed_rest_spread_arguments(ctx.expected_types, None, ctx.args).unwrap_or_else(|| {
          // Unknown suffixes cannot erase independently known prefix types.
          // This partial check does not prove bounds that may depend on the suffix.
          complete_arguments = false;
          let prefix = ctx
            .args
            .iter()
            .take_while(|arg| !matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
            .cloned()
            .collect::<Vec<_>>();
          (CalcitList::from(prefix.as_slice()), ctx.expected_types.to_vec())
        })
      }
    };
    expanded_args = arguments;
    expanded_types = expected_types;
    CheckContext {
      args: &expanded_args,
      expected_types: &expanded_types,
      ..ctx
    }
  } else {
    ctx
  };

  let actual_types = ctx
    .args
    .iter()
    .map(|arg| resolve_type_value(arg, ctx.scope_types))
    .collect::<Vec<_>>();
  let actual_context = actual_types.iter().flatten().cloned().collect::<Vec<_>>();
  let mut proof = ctx.scope_types.call_type_proof(ctx.generics, ctx.expected_types, &actual_context);
  if !ctx.generics.is_empty() {
    super::type_inference::prepare_generic_call_inputs(
      &mut proof,
      ctx.generics,
      ctx.expected_types,
      None,
      ctx
        .args
        .iter()
        .zip(&actual_types)
        .enumerate()
        .filter_map(|(index, (argument, actual))| {
          let expected = ctx.expected_types.get(index).or_else(|| {
            ctx
              .expected_types
              .last()
              .filter(|last| matches!(last.as_ref(), CalcitTypeAnnotation::Variadic(_)))
          })?;
          let expected = match expected.as_ref() {
            CalcitTypeAnnotation::Variadic(inner) => inner.as_ref(),
            _ => expected.as_ref(),
          };
          Some((argument, actual.as_deref()?, expected))
        }),
    );
  }
  let output_only_callback_generics = super::output_only_callback_generics(ctx.generics, ctx.expected_types, None);
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = output_only_callback_generics
    .iter()
    .filter_map(|name| {
      let variable = CalcitTypeAnnotation::TypeVar(name.clone());
      proof.result(&variable).map(|resolved| (name.clone(), resolved))
    })
    .collect();
  // A later argument may name a wider type, such as a union, that accepts an
  // earlier narrower one; start from that common bound instead of letting
  // the first argument fix the variable (#2608). Argument proof below still
  // checks variance and invariant references.
  for name in ctx.generics {
    if let Some(widened) = proof.widened_input_binding(name) {
      bindings.insert(name.clone(), widened);
    }
  }
  let mut has_arg_mismatch = false;
  for (idx, (arg, expected_type)) in ctx.args.iter().zip(ctx.expected_types.iter()).enumerate() {
    if matches!(expected_type.as_ref(), CalcitTypeAnnotation::Dynamic) {
      continue;
    }

    // Handle variadic argument type
    if let CalcitTypeAnnotation::Variadic(inner_type) = expected_type.as_ref() {
      for (rest_idx, rest_arg) in ctx.args.iter().skip(idx).enumerate() {
        let expected_rest_type = inner_type.substitute_type_vars(&bindings);
        if let Some(actual_type) = actual_types.get(idx + rest_idx).and_then(Option::as_ref) {
          let mut candidate = bindings.clone();
          // Keep the generic until matching so closed bottom bindings can refine.
          let compatible = !proof.prove(actual_type, inner_type).is_mismatch()
            && actual_type.as_ref().compatible_with_bindings(inner_type.as_ref(), &mut candidate);
          let matches = compatible
            || !expected_rest_type.contains_type_var()
              && !may_rebind_local(rest_arg)
              && expression_is_proven_for(rest_arg, &expected_rest_type, ctx.scope_types, false);
          if matches {
            if compatible {
              bindings = candidate;
            }
            let bound_rest_type = inner_type.substitute_type_vars(&bindings);
            if has_known_member_mismatch(rest_arg, &bound_rest_type, ctx.scope_types) {
              has_arg_mismatch = true;
              ctx.emit_warning(idx + rest_idx + 1, bound_rest_type.as_ref(), actual_type.as_ref(), &make_warning);
            }
          } else {
            has_arg_mismatch = true;
            ctx.emit_warning(idx + rest_idx + 1, expected_rest_type.as_ref(), actual_type.as_ref(), &make_warning);
          }
        }
      }
      break;
    }

    if let Some(actual_type) = actual_types.get(idx).cloned().flatten() {
      let callback_needs_inference = matches!(actual_type.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::DynFn)
        || matches!(actual_type.as_ref(), CalcitTypeAnnotation::Fn(signature)
          if signature.generics.is_empty() && signature.where_bounds.is_empty()
            && (matches!(signature.return_type.as_ref(), CalcitTypeAnnotation::Dynamic) || signature.return_type.contains_type_var()));
      let actual_type = if callback_needs_inference
        && matches!(expected_type.as_ref(), CalcitTypeAnnotation::Fn(_))
        && let Calcit::List(callback) = arg
      {
        infer_unhinted_callback_signature(callback, ctx.scope_types).unwrap_or(actual_type)
      } else {
        actual_type
      };
      let actual_type = callback_tail_tuple_evidence(arg, &actual_type, expected_type, ctx.scope_types).unwrap_or(actual_type);
      super::broad_type_evidence::record_argument(broad_slot_owner.as_ref(), idx, expected_type, &actual_type);
      let expected_for_proof = if let Some(signature) = expected_type.resolve_to_nonoptional_fn() {
        let mut input_types = signature.arg_types.clone();
        input_types.extend(signature.rest_type.iter().cloned());
        let input_vars = crate::calcit::type_annotation::free_type_variable_names(&input_types);
        let return_vars = crate::calcit::type_annotation::free_type_variable_names(std::slice::from_ref(&signature.return_type));
        let unbound_deferred = return_vars
          .into_iter()
          .filter(|name| {
            output_only_callback_generics.contains(name)
              && !input_vars.contains(name)
              && proof.result(&CalcitTypeAnnotation::TypeVar(name.clone())).is_none()
          })
          .map(|name| (name, calcit::DYNAMIC_TYPE.clone()))
          .collect::<HashMap<_, _>>();
        if unbound_deferred.is_empty() {
          expected_type.clone()
        } else {
          let mut signature = signature.as_ref().clone();
          // Preserve the return shape and already-established bindings while
          // masking only individually unbound ordinary-argument-owned output slots (#2282).
          signature.return_type = signature.return_type.substitute_free_type_vars(&unbound_deferred);
          Arc::new(CalcitTypeAnnotation::Fn(Arc::new(signature)))
        }
      } else {
        expected_type.clone()
      };
      let input_proof = proof.prove(&actual_type, &expected_for_proof);
      let compatible = if expected_type.resolve_to_nonoptional_fn().is_some() {
        // The call proof was prepared from every argument's safe input
        // evidence. A callback return may validate an already-bound output
        // variable, but it must not create that binding on its own.
        !input_proof.is_mismatch()
      } else if expected_type.contains_type_var() || actual_type.contains_type_var() {
        let mut candidate = bindings.clone();
        let matches = actual_type
          .as_ref()
          .compatible_with_bindings(expected_type.as_ref(), &mut candidate);
        if matches {
          bindings = candidate;
        }
        matches
      } else {
        actual_type.as_ref().compatible_with_bindings(expected_type.as_ref(), &mut bindings)
      };
      // A definite contradiction cannot be accepted by the migration relation;
      // unresolved boundaries retain their existing ordinary-checking policy.
      if (input_proof.is_mismatch() || !compatible)
        && !(!expected_type.contains_type_var()
          && !may_rebind_local(arg)
          && expression_is_proven_for(arg, expected_type, ctx.scope_types, false))
      {
        has_arg_mismatch = true;
        let diagnostic_expected = expected_type.substitute_type_vars(&bindings);
        ctx.emit_warning(idx + 1, diagnostic_expected.as_ref(), actual_type.as_ref(), &make_warning);
      } else {
        let bound_expected = expected_type.substitute_type_vars(&bindings);
        if has_known_member_mismatch(arg, &bound_expected, ctx.scope_types) {
          has_arg_mismatch = true;
          ctx.emit_warning(idx + 1, bound_expected.as_ref(), actual_type.as_ref(), &make_warning);
        }
      }
    } else {
      // An argument of unknown type cannot confirm a candidate.
      super::broad_type_evidence::record_argument(broad_slot_owner.as_ref(), idx, expected_type, &crate::calcit::DYNAMIC_TYPE);
    }
  }
  if !complete_arguments {
    // Slots filled by an unexpanded spread are unknown too.
    for (idx, expected_type) in ctx.expected_types.iter().enumerate().skip(ctx.args.len()) {
      super::broad_type_evidence::record_argument(broad_slot_owner.as_ref(), idx, expected_type, &crate::calcit::DYNAMIC_TYPE);
    }
  }

  if complete_arguments {
    check_generic_trait_bounds(&ctx, &bindings, Some(&proof), declared, has_arg_mismatch);
  }
}

/// An accepted argument whose join was open may still hold a literal member
/// that contradicts the contract, e.g. `{} (:a :x) (:b true)` for
/// `Map Tag (String | Tag)`: the join is `Map Tag Dynamic`, but `true` is known (#2589).
fn has_known_member_mismatch(arg: &Calcit, expected: &CalcitTypeAnnotation, scope: &ScopeTypes) -> bool {
  // Only literal containers carry member evidence that the join dropped. A
  // spread operand is a whole collection, not one member, so it is skipped.
  !expected.contains_type_var()
    && !matches!(arg, Calcit::List(items) if items.iter().any(|item| matches!(item, Calcit::Syntax(CalcitSyntax::ArgSpread, _))))
    && collection_literal_matches(arg, expected, |_, _| true).is_some()
    && expression_has_known_mismatch(arg, expected, scope)
}

/// Where a call compares or hashes an argument by value.
#[derive(Clone, Copy)]
enum ValueIdentityRole {
  Equality,
  SetMember,
  MapKey,
}

/// Argument positions that a core call compares or hashes by value.
fn proc_value_identity_positions(proc: &CalcitProc, arg_count: usize) -> Vec<(usize, ValueIdentityRole)> {
  use ValueIdentityRole::*;
  match proc {
    CalcitProc::NativeEquals => (0..arg_count).map(|idx| (idx, Equality)).collect(),
    CalcitProc::Set => (0..arg_count).map(|idx| (idx, SetMember)).collect(),
    CalcitProc::NativeInclude | CalcitProc::NativeExclude | CalcitProc::NativeSetIncludes => vec![(1, SetMember)],
    CalcitProc::NativeMap => (0..arg_count).step_by(2).map(|idx| (idx, MapKey)).collect(),
    CalcitProc::NativeMapAssoc => (1..arg_count).step_by(2).map(|idx| (idx, MapKey)).collect(),
    CalcitProc::NativeMapDissoc => (1..arg_count).map(|idx| (idx, MapKey)).collect(),
    CalcitProc::NativeMapGet | CalcitProc::NativeMapContains => vec![(1, MapKey)],
    _ => vec![],
  }
}

/// Reject value equality and hashing on values statically proven to be
/// external-object host handles. Dynamic, `JsObject` and unresolved arguments
/// stay open.
fn check_host_value_identity(
  head_name: &str,
  args: &CalcitList,
  positions: &[(usize, ValueIdentityRole)],
  scope_types: &ScopeTypes,
  call: &CallTypeCheckInfo<'_>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  let CallTypeCheckInfo { file_ns, def_name, .. } = *call;
  for &(idx, role) in positions {
    let Some(arg) = args.get(idx) else { continue };
    let Some(actual_type) = resolve_type_value(arg, scope_types) else {
      continue;
    };
    if !super::is_host_value_type(actual_type.as_ref()) {
      continue;
    }
    let position = match role {
      ValueIdentityRole::Equality => format!("compares arg {} by value", idx + 1),
      ValueIdentityRole::SetMember => format!("hashes arg {} as a Set member", idx + 1),
      ValueIdentityRole::MapKey => format!("hashes arg {} as a Map key", idx + 1),
    };
    let warning_location = arg.get_location().or_else(|| call.call_location.clone());
    gen_check_warning_code_at(
      format!(
        "[Error] `{head_name}` {position}, but `{}` is a host value with no value equality or hash; compare host references with `identical?` or decode the host value into Calcit data first, at {file_ns}/{def_name}",
        diagnostic_type_string(actual_type.as_ref()),
      ),
      "E_HOST_VALUE_EQUALITY",
      file_ns,
      warning_location,
      check_warnings,
    );
  }
}

/// Returns `true` when `ty` is statically known to be function-valued (or a
/// container/wrapper directly holding a function), which has no structural
/// `Eq`/`Hash` implementation and cannot serve as a `Map` key or `Set` element.
pub(super) fn is_non_hashable_function_type(ty: &CalcitTypeAnnotation) -> bool {
  let expanded = CalcitTypeAnnotation::expand_value_type_aliases(&Arc::new(ty.clone()));
  match expanded.as_ref() {
    CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn | CalcitTypeAnnotation::Macro(_) => true,
    CalcitTypeAnnotation::TypeRef(name, args) => {
      let stripped = name.trim_start_matches('\'').trim_start_matches(':');
      if matches!(stripped, "AnyFn" | "calcit.core/AnyFn" | "Fn" | "calcit.core/Fn") {
        return true;
      }
      if matches!(stripped, "Option" | "calcit.core/Option" | "Result" | "calcit.core/Result") {
        return args.iter().any(|arg| is_non_hashable_function_type(arg.as_ref()));
      }
      false
    }
    CalcitTypeAnnotation::Enum(def, args)
      if matches!(
        def.definition_ref().map(|r| r.as_ref()),
        Some("calcit.core/Option" | "calcit.core/Result")
      ) =>
    {
      args.iter().any(|arg| is_non_hashable_function_type(arg.as_ref()))
    }
    CalcitTypeAnnotation::List(inner) | CalcitTypeAnnotation::Set(inner) | CalcitTypeAnnotation::Variadic(inner) => {
      is_non_hashable_function_type(inner.as_ref())
    }
    CalcitTypeAnnotation::Map(k, v) => is_non_hashable_function_type(k.as_ref()) || is_non_hashable_function_type(v.as_ref()),
    CalcitTypeAnnotation::Tuple(items) => items.iter().any(|item| is_non_hashable_function_type(item.as_ref())),
    _ => false,
  }
}

/// Reject function-valued (`Fn` / `AnyFn`) arguments in `Map` key and `Set`
/// element positions statically during preprocessing so they never reach late
/// WASM lowering or rely on backend-divergent closure identity hashing.
fn check_hashable_collection_keys(
  head_name: &str,
  args: &CalcitList,
  positions: &[(usize, ValueIdentityRole)],
  scope_types: &ScopeTypes,
  call: &CallTypeCheckInfo<'_>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  let CallTypeCheckInfo { file_ns, def_name, .. } = *call;
  if super::is_core_or_replay_ns(file_ns) {
    return;
  }
  for &(idx, role) in positions {
    if matches!(role, ValueIdentityRole::Equality) {
      continue;
    }
    let Some(arg) = args.get(idx) else { continue };
    let Some(actual_type) = resolve_type_value(arg, scope_types) else {
      continue;
    };
    if !is_non_hashable_function_type(actual_type.as_ref()) {
      continue;
    }
    let position = match role {
      ValueIdentityRole::SetMember => format!("hashes arg {} as a Set element", idx + 1),
      ValueIdentityRole::MapKey => format!("hashes arg {} as a Map key", idx + 1),
      ValueIdentityRole::Equality => unreachable!("Equality skipped above"),
    };
    let warning_location = arg.get_location().or_else(|| call.call_location.clone());
    gen_check_warning_code_at(
      format!(
        "[Error] `{head_name}` {position}, but `{}` is function-valued and does not implement structural `Eq`/`Hash`; use a hashable key (e.g. `Tag`, `String`, `Number`, or nominal `Struct`/`Enum`) instead, at {file_ns}/{def_name}",
        diagnostic_type_string(actual_type.as_ref()),
      ),
      "E_NON_HASHABLE_KEY",
      file_ns,
      warning_location,
      check_warnings,
    );
  }
}

fn receiver_collection_value_identity_positions(
  op_name: &str,
  args: &CalcitList,
  scope_types: &ScopeTypes,
) -> Vec<(usize, ValueIdentityRole)> {
  use ValueIdentityRole::*;
  let Some(receiver) = args.first() else {
    return vec![];
  };
  let Some(receiver_ty) = resolve_type_value(receiver, scope_types) else {
    return vec![];
  };
  let expanded = CalcitTypeAnnotation::expand_value_type_aliases(&receiver_ty);
  match expanded.as_ref() {
    CalcitTypeAnnotation::Map(_, _) => match op_name {
      "assoc" => (1..args.len()).step_by(2).map(|idx| (idx, MapKey)).collect(),
      "dissoc" => (1..args.len()).map(|idx| (idx, MapKey)).collect(),
      "get" | "contains?" if args.len() >= 2 => vec![(1, MapKey)],
      _ => vec![],
    },
    CalcitTypeAnnotation::Set(_) => match op_name {
      "include" | "exclude" | "includes?" => (1..args.len()).map(|idx| (idx, SetMember)).collect(),
      _ => vec![],
    },
    _ => vec![],
  }
}

// ---------------------------------------------------------------------------
// Public check functions
// ---------------------------------------------------------------------------

/// Check Proc argument types against type signature
pub(crate) fn check_proc_arg_types(
  proc: &CalcitProc,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  call_location: Option<NodeLocation>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  if matches!(proc, CalcitProc::NativeNamedEnumNew) {
    check_enum_construction(args, scope_types, file_ns, def_name, check_warnings);
    return;
  }

  // Get type signature for this proc
  let Some(signature) = proc.get_type_signature() else {
    return;
  };

  if matches!(proc, CalcitProc::NativeTraitCall) {
    let mut call = vec![Calcit::Proc(*proc)];
    call.extend(args.iter().cloned());
    if let Some(signature) = super::type_inference::lowered_trait_method_signature(&CalcitList::from(call.as_slice()), scope_types) {
      // The builtin only transports a dispatch request. Its open signature
      // cannot replace the selected method's actual input contract.
      let method_args = args.skip(2).expect("resolved trait method has trait and method operands");
      let method_schema = Arc::new(CalcitTypeAnnotation::Fn(signature.clone()));
      check_method_call_arg_types_with_declared(
        &Calcit::Proc(*proc),
        &signature,
        Some((file_ns, &method_schema)),
        &method_args,
        scope_types,
        &CallTypeCheckInfo {
          file_ns,
          def_name,
          call_location,
        },
        check_warnings,
      );
      return;
    }
  }

  // Every tuple is `Countable`, so `.count` on a heterogeneous tuple is not a `List T` read.
  if matches!(proc, CalcitProc::NativeListCount)
    && args.len() == 1
    && let Some(receiver_type) = args.first().and_then(|receiver| resolve_type_value(receiver, scope_types))
    && matches!(
      CalcitTypeAnnotation::expand_schema_alias(&receiver_type).as_ref(),
      CalcitTypeAnnotation::Tuple(_)
    )
  {
    return;
  }

  // A tuple slot read is checked by its literal index instead of as `List T`.
  // Other arities fall through to the ordinary proc check.
  if matches!(proc, CalcitProc::NativeListNth)
    && args.len() == 2
    && let (Some(receiver), Some(index)) = (args.first(), args.get(1))
    && let Some(receiver_type) = resolve_type_value(receiver, scope_types)
    && let receiver_type = CalcitTypeAnnotation::expand_schema_alias(&receiver_type)
    && let CalcitTypeAnnotation::Tuple(slots) = receiver_type.as_ref()
  {
    // A computed index on a homogeneous tuple reads it as `List T`, as the
    // generated `get` / `last` lowering does.
    let computed_list_read = !matches!(index, Calcit::Number(_))
      && CalcitTypeAnnotation::homogeneous_tuple_item(slots).is_some()
      && resolve_type_value(index, scope_types)
        .is_some_and(|index_type| matches!(index_type.as_ref(), CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Dynamic));
    if let Err(reason) = super::type_inference::tuple_literal_index(index, slots.len())
      && !computed_list_read
    {
      gen_check_warning_code_at(
        format!(
          "[Error] tuple `{}` cannot be read at `{index}`: {reason}, in call at {file_ns}/{def_name}",
          receiver_type.to_brief_string()
        ),
        "E_TUPLE_INDEX",
        file_ns,
        index.get_location().or_else(|| call_location.clone()),
        check_warnings,
      );
    }
    return;
  }

  // Literal spread changes the call shape, not its argument contract. Keep
  // ordinary checking (including eval) aligned with the proof traversal.
  // Only inspect the expanded operands; leave the executable call unchanged.
  let expanded_args;
  let args = if args.iter().any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _))) {
    match super::type_inference::expand_literal_call_arguments(args) {
      Ok(arguments) => {
        expanded_args = arguments;
        &expanded_args
      }
      Err(_) => return,
    }
  } else {
    args
  };

  // Check argument count
  let Some(arity) = proc.arity() else {
    return;
  };
  let min_count = arity.min;
  let max_count = arity.max.unwrap_or(usize::MAX);
  let has_variadic = arity.max.is_none();
  let actual_count = args.len();
  let arity_location = || {
    call_location
      .clone()
      .unwrap_or_else(|| NodeLocation::new(Arc::from(file_ns), Arc::from(super::GENERATED_DEF), Arc::from(vec![])))
  };

  if *proc == CalcitProc::NativeStructWithAt && actual_count > 0 && !(actual_count - 1).is_multiple_of(3) {
    super::gen_check_warning_with_location_code(
      format!("[Error] Proc `{proc}` expects a Struct followed by index/tag/value triples, got {actual_count} args"),
      "E_PROC_ARITY",
      arity_location(),
      check_warnings,
    );
    return;
  }
  if *proc == CalcitProc::NativeMapAssoc && actual_count >= min_count && actual_count.is_multiple_of(2) {
    super::gen_check_warning_with_location_code(
      format!("[Error] Proc `{proc}` expects a Map followed by key/value pairs, got {actual_count} args"),
      "E_PROC_ARITY",
      arity_location(),
      check_warnings,
    );
    return;
  }
  if !has_variadic {
    if actual_count < min_count || actual_count > max_count {
      let expected_str = if min_count == max_count {
        format!("{min_count}")
      } else {
        format!("{min_count}~{max_count}")
      };
      super::gen_check_warning_with_location_code(
        format!(
          "[Error] Proc `{}` expects {} args, got {} in call `({} {})`, at {file_ns}/{def_name}",
          proc.as_ref(),
          expected_str,
          actual_count,
          proc.as_ref(),
          args.iter().map(|a| format!("{a}")).collect::<Vec<_>>().join(" ")
        ),
        "E_PROC_ARITY",
        arity_location(),
        check_warnings,
      );
    }
  } else if actual_count < min_count {
    super::gen_check_warning_with_location_code(
      format!(
        "[Error] Proc `{}` expects at least {} args, got {} in call `({} {})`, at {file_ns}/{def_name}",
        proc.as_ref(),
        min_count,
        actual_count,
        proc.as_ref(),
        args.iter().map(|a| format!("{a}")).collect::<Vec<_>>().join(" ")
      ),
      "E_PROC_ARITY",
      arity_location(),
      check_warnings,
    );
  }

  let identity_positions = proc_value_identity_positions(proc, actual_count);
  let call_info = CallTypeCheckInfo {
    file_ns,
    def_name,
    call_location: call_location.clone(),
  };
  check_host_value_identity(proc.as_ref(), args, &identity_positions, scope_types, &call_info, check_warnings);
  check_hashable_collection_keys(proc.as_ref(), args, &identity_positions, scope_types, &call_info, check_warnings);

  if matches!(
    proc,
    CalcitProc::NativeStruct | CalcitProc::NativeStructGet | CalcitProc::NativeStructNth | CalcitProc::NativeLooseStruct
  ) {
    return;
  }

  let expected_types = match proc {
    CalcitProc::Foldl | CalcitProc::NativeListFoldl | CalcitProc::NativeMapFoldKv | CalcitProc::NativeListFoldlShortcut => {
      specialize_collection_fold_expected_types(args, scope_types, &signature.arg_types)
        .map(|specialized| carry_callback_slot_features(&signature.arg_types, specialized))
        .unwrap_or_else(|| signature.arg_types.clone())
    }
    CalcitProc::NativeStructWithAt => {
      let mut expected = vec![signature.arg_types[0].clone()];
      let triple = [
        Arc::new(CalcitTypeAnnotation::Number),
        Arc::new(CalcitTypeAnnotation::Tag),
        crate::calcit::DYNAMIC_TYPE.clone(),
      ];
      for _ in 0..actual_count.saturating_sub(1) / 3 {
        expected.extend(triple.iter().cloned());
      }
      expected
    }
    CalcitProc::NativeMapAssoc => {
      let mut expected = vec![signature.arg_types[0].clone()];
      let pair = [signature.arg_types[1].clone(), signature.arg_types[2].clone()];
      for _ in 0..actual_count.saturating_sub(1) / 2 {
        expected.extend(pair.iter().cloned());
      }
      expected
    }
    CalcitProc::Sort | CalcitProc::NativeListSort => specialize_collection_sort_expected_types(args, scope_types, &signature.arg_types)
      .map(|specialized| carry_callback_slot_features(&signature.arg_types, specialized))
      .unwrap_or_else(|| signature.arg_types.clone()),
    _ => signature.arg_types.clone(),
  };

  // Parameter omission is represented by Proc arity metadata. A nil-joined
  // T? remains a value type here and must accept either T or nil.
  let mut bindings = proc_widened_peer_bindings(proc, args, &expected_types, scope_types);

  for (idx, (arg, expected_type)) in args.iter().zip(expected_types.iter()).enumerate() {
    if let CalcitTypeAnnotation::Variadic(inner_type) = expected_type.as_ref() {
      // Collection constructors use Variadic<T> as common-type inference evidence and
      // deliberately fall back to Dynamic for heterogeneous literals. Other operations
      // opt into using it as a homogeneous call contract.
      if !proc.checks_variadic_arg_types() {
        break;
      }
      for (rest_idx, rest_arg) in args.iter().skip(idx).enumerate() {
        let expected_rest_type = inner_type.substitute_type_vars(&bindings);
        if let Some(actual_type) = resolve_type_value(rest_arg, scope_types)
          && !actual_type.as_ref().compatible_with_bindings(inner_type.as_ref(), &mut bindings)
        {
          let expected_str = diagnostic_type_string(expected_rest_type.as_ref());
          let actual_str = diagnostic_type_string(actual_type.as_ref());
          let warning_location = rest_arg.get_location().or_else(|| call_location.clone());
          gen_check_warning_code_at(
            append_option_migration_hint(
              format!(
                "[Error] Proc `{}` arg {} expects type `{expected_str}`, but got `{actual_str}` in call at {file_ns}/{def_name}",
                proc.as_ref(),
                idx + rest_idx + 1
              ),
              expected_rest_type.as_ref(),
              actual_type.as_ref(),
            ),
            "E_PROC_ARG_TYPE_MISMATCH",
            file_ns,
            warning_location,
            check_warnings,
          );
        }
      }
      break;
    }

    let expected_type = expected_type.substitute_type_vars(&bindings);
    if matches!(expected_type.as_ref(), CalcitTypeAnnotation::Dynamic) {
      continue;
    }

    if let Some(actual_type) = resolve_type_value(arg, scope_types)
      && !actual_type.as_ref().compatible_with_bindings(expected_type.as_ref(), &mut bindings)
    {
      let expected_str = diagnostic_type_string(expected_type.as_ref());
      let actual_str = diagnostic_type_string(actual_type.as_ref());
      let warning_location = arg.get_location().or_else(|| call_location.clone());
      gen_check_warning_code_at(
        append_option_migration_hint(
          format!(
            "[Error] Proc `{}` arg {} expects type `{expected_str}`, but got `{actual_str}` in call at {file_ns}/{def_name}",
            proc.as_ref(),
            idx + 1
          ),
          expected_type.as_ref(),
          actual_type.as_ref(),
        ),
        "E_PROC_ARG_TYPE_MISMATCH",
        file_ns,
        warning_location,
        check_warnings,
      );
    }
  }

  let declared_schema = program::lookup_def_schema(calcit::CORE_NS, proc.as_ref());
  if let Some(schema_fn) = declared_schema.resolve_to_fn() {
    let selected_case = select_fn_case(schema_fn.as_ref(), calcit::CORE_NS, args, scope_types);
    let active_fn = selected_case.as_deref().unwrap_or_else(|| schema_fn.as_ref());
    if !active_fn.where_bounds.is_empty() {
      let head_proc = Calcit::Proc(*proc);
      let bound_expected = expected_types_with_rest(&active_fn.arg_types, active_fn.rest_type.as_ref());
      let ctx = CheckContext {
        head_form: &head_proc,
        is_core_nth: false,
        args,
        expected_types: bound_expected.as_ref(),
        generics: &active_fn.generics,
        where_bounds: &active_fn.where_bounds,
        scope_types,
        file_ns,
        call_location,
        warning_code: "E_PROC_ARG_TYPE_MISMATCH",
        check_warnings,
      };
      check_generic_trait_bounds_with_declared(&ctx, &bindings, Some((calcit::CORE_NS, &declared_schema)));
    }
  }
}

/// Proc signatures name their type variables implicitly. As for function
/// calls, a later argument of a wider type (such as `Map Tag Scalar` after
/// `Map Tag Number` for `&merge`) sets the variable to that common bound
/// instead of the first argument fixing it (#2608). Only bounds that accept
/// every argument's evidence are used; anything else keeps first-binding order.
fn proc_widened_peer_bindings(
  proc: &CalcitProc,
  args: &CalcitList,
  expected_types: &[Arc<CalcitTypeAnnotation>],
  scope_types: &ScopeTypes,
) -> HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> {
  let generics = crate::calcit::type_annotation::free_type_variable_names(expected_types);
  if generics.is_empty() {
    return HashMap::new();
  }
  let checks_variadic = proc.checks_variadic_arg_types();
  let mut pairs = vec![];
  for (idx, arg) in args.iter().enumerate() {
    let expected = match expected_types.get(idx).or_else(|| expected_types.last()) {
      Some(expected) => match expected.as_ref() {
        CalcitTypeAnnotation::Variadic(inner) if checks_variadic => inner.clone(),
        CalcitTypeAnnotation::Variadic(_) => break,
        _ if idx >= expected_types.len() => break,
        _ => expected.clone(),
      },
      None => break,
    };
    let Some(actual) = resolve_type_value(arg, scope_types) else {
      continue;
    };
    pairs.push((arg, actual, expected));
  }
  let actual_context = pairs.iter().map(|(_, actual, _)| actual.clone()).collect::<Vec<_>>();
  let mut proof = scope_types.call_type_proof(&generics, expected_types, &actual_context);
  super::type_inference::prepare_generic_call_inputs(
    &mut proof,
    &generics,
    expected_types,
    None,
    pairs
      .iter()
      .map(|(arg, actual, expected)| (*arg, actual.as_ref(), expected.as_ref())),
  );
  generics
    .iter()
    .filter_map(|name| proof.widened_input_binding(name).map(|bound| (name.clone(), bound)))
    .collect()
}

/// Check core arithmetic fn arguments (hardcoded :number for +, -, *, /).
pub(crate) fn check_core_fn_arg_types(
  fn_info: &CalcitFn,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  call_location: Option<NodeLocation>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  if fn_info.def_ns.as_ref() != calcit::CORE_NS {
    return;
  }

  if matches!(fn_info.name.as_ref(), "=" | "not=") {
    let positions = (0..args.len()).map(|idx| (idx, ValueIdentityRole::Equality)).collect::<Vec<_>>();
    let head_name = format!("calcit.core/{}", fn_info.name);
    check_host_value_identity(
      &head_name,
      args,
      &positions,
      scope_types,
      &CallTypeCheckInfo {
        file_ns,
        def_name,
        call_location: call_location.clone(),
      },
      check_warnings,
    );
  }

  let core_collection_positions = receiver_collection_value_identity_positions(fn_info.name.as_ref(), args, scope_types);
  if !core_collection_positions.is_empty() {
    let head_name = format!("calcit.core/{}", fn_info.name);
    check_hashable_collection_keys(
      &head_name,
      args,
      &core_collection_positions,
      scope_types,
      &CallTypeCheckInfo {
        file_ns,
        def_name,
        call_location: call_location.clone(),
      },
      check_warnings,
    );
  }

  if !fn_info.arg_types.is_empty()
    && fn_info
      .arg_types
      .iter()
      .any(|t| !matches!(t.as_ref(), CalcitTypeAnnotation::Dynamic))
  {
    return;
  }

  let needs_number_args = matches!(fn_info.name.as_ref(), "+" | "-" | "*" | "/");
  if !needs_number_args {
    return;
  }

  let expected_type = tag_annotation("number");

  for (idx, arg) in args.iter().enumerate() {
    if let Some(actual_type) = resolve_type_value(arg, scope_types)
      && !actual_type.as_ref().is_compatible_with(expected_type.as_ref())
    {
      let actual_str = diagnostic_type_string(actual_type.as_ref());
      let warning_location = arg.get_location().or_else(|| call_location.clone());
      gen_check_warning_code_at(
        append_option_migration_hint(
          format!(
            "[Error] Function `calcit.core/{}` arg {} expects type `:number`, but got `{actual_str}` in call at {file_ns}/{def_name}",
            fn_info.name,
            idx + 1
          ),
          expected_type.as_ref(),
          actual_type.as_ref(),
        ),
        "E_CORE_FN_ARG_TYPE_MISMATCH",
        file_ns,
        warning_location,
        check_warnings,
      );
    }
  }
}

/// Find erased positions relative to a fixed write contract, not merely any
/// Dynamic nested somewhere in a type (which may be intentionally open).
fn reset_type_erases_contract(actual: &CalcitTypeAnnotation, expected: &CalcitTypeAnnotation) -> bool {
  use CalcitTypeAnnotation as T;
  match (actual, expected) {
    // Explicitly opaque function storage promises no concrete call signature.
    (_, T::Dynamic) | (T::DynFn, T::DynFn) => false,
    (T::Dynamic | T::DynFn, _) => true,
    (T::List(a), T::List(e))
    | (T::Set(a), T::Set(e))
    | (T::Ref(a, _), T::Ref(e, _))
    | (T::Nullable(a, NullableOrigin::Inferred), T::Nullable(e, NullableOrigin::Inferred))
    | (T::Nullable(a, NullableOrigin::JsHost), T::Nullable(e, NullableOrigin::JsHost))
    | (T::Variadic(a), T::Variadic(e)) => reset_type_erases_contract(a, e),
    (T::Map(ak, av), T::Map(ek, ev)) => reset_type_erases_contract(ak, ek) || reset_type_erases_contract(av, ev),
    (T::TypeRef(_, a), T::TypeRef(_, e)) | (T::Struct(_, a), T::Struct(_, e)) | (T::Enum(_, a), T::Enum(_, e)) => {
      a.iter().zip(e.iter()).any(|(a, e)| reset_type_erases_contract(a, e))
    }
    (T::Fn(a), T::Fn(e)) => {
      a.arg_types
        .iter()
        .zip(e.arg_types.iter())
        .any(|(a, e)| reset_type_erases_contract(a, e))
        || reset_type_erases_contract(&a.return_type, &e.return_type)
        || a
          .rest_type
          .as_ref()
          .zip(e.rest_type.as_ref())
          .is_some_and(|(a, e)| reset_type_erases_contract(a, e))
    }
    _ => false,
  }
}

/// Literal constructors provide stronger evidence than their homogeneous
/// inferred types, especially for empty collections and nested empty values.
fn reset_value_erases_contract(value: &Calcit, expected: &CalcitTypeAnnotation, scope: &ScopeTypes) -> bool {
  use CalcitTypeAnnotation as T;
  // A guaranteed exit supplies no payload and cannot erase a write contract.
  if super::type_inference::expression_definitely_diverges(value) {
    return false;
  }
  if matches!(expected, T::Dynamic) {
    return false;
  }
  if let Calcit::List(items) = value {
    match (items.first(), expected) {
      (Some(Calcit::Proc(CalcitProc::List)), T::List(inner)) | (Some(Calcit::Proc(CalcitProc::Set)), T::Set(inner)) => {
        return items.iter().skip(1).any(|item| reset_value_erases_contract(item, inner, scope));
      }
      (Some(Calcit::Proc(CalcitProc::NativeMap)), T::Map(key, val)) if items.len() % 2 == 1 => {
        return items
          .iter()
          .skip(1)
          .enumerate()
          .any(|(index, item)| reset_value_erases_contract(item, if index % 2 == 0 { key } else { val }, scope));
      }
      (Some(Calcit::Proc(CalcitProc::NativeNamedEnumNew)), _) if expected.is_option_type() => {
        let is_core_option = matches!(items.get(1), Some(Calcit::Import(import))
          if import.ns.as_ref() == calcit::CORE_NS && import.def.as_ref() == "Option");
        match items.get(2) {
          Some(Calcit::Tag(variant)) if is_core_option && variant.ref_str() == "none" && items.len() == 3 => return false,
          Some(Calcit::Tag(variant))
            if is_core_option
              && variant.ref_str() == "some"
              && items.len() == 4
              && let T::TypeRef(_, args) = expected
              && let Some(inner) = args.first() =>
          {
            return reset_value_erases_contract(&items[3], inner, scope);
          }
          _ => {}
        }
      }
      _ => {}
    }
  }
  let actual = resolve_type_value(value, scope).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone());
  reset_type_erases_contract(actual.as_ref(), expected) || !actual.is_compatible_with(expected)
}

/// A mutable reference's payload type is fixed by its declaration/initializer,
/// not widened by an incompatible write before a later typed read.
pub(super) fn check_reset_arg_types(
  head_form: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  let payload = args.first().and_then(|target| resolve_type_value(target, scope_types));
  let payload = match payload.as_deref() {
    Some(CalcitTypeAnnotation::Ref(inner, _)) => inner.clone(),
    _ => calcit::DYNAMIC_TYPE.clone(),
  };
  // A payload-free initializer (e.g. `ref (Option :none)`) fixes the slot to
  // Never. References are invariant, so later writes never widen it; point the
  // user at the initializer instead of the write.
  let fixed_by_empty_initializer = payload.contains_never();
  let expected_types = [
    Arc::new(CalcitTypeAnnotation::Ref(payload.clone(), calcit::FnOpenReasonNote(None))),
    payload,
  ];
  let ctx = CheckContext {
    head_form,
    is_core_nth: false,
    args,
    expected_types: &expected_types,
    generics: &[],
    where_bounds: &[],
    scope_types,
    file_ns,
    call_location: head_form.get_location(),
    warning_code: "E_RESET_ARG_TYPE_MISMATCH",
    check_warnings,
  };
  let message = |index, expected: &str, actual: &str, expr: String| {
    let hint = if index == 2 && fixed_by_empty_initializer {
      "; the reference type was fixed by an empty initializer and later writes do not widen it; give the initializer explicit type context, e.g. `ref $ assert-type (Option :none) $ :: 'Option 'Number`"
    } else {
      ""
    };
    format!("[Error] `reset!` arg {index} expects type `{expected}`, but got `{actual}`{hint}\n  Expression: ({expr})")
  };
  if let Some(value) = args.get(1) {
    let actual = resolve_type_value(value, scope_types).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone());
    let expected = expected_types[1].as_ref();
    // Unknown positions cannot establish a concrete payload contract. Literal
    // constructors can prove empty/nested values without inventing element types.
    // Explicit Dynamic positions stay open; compatibility mode is unchanged.
    if super::strict_types_enabled()
      && super::should_emit_project_source_lint(file_ns)
      && reset_value_erases_contract(value, expected, scope_types)
    {
      ctx.emit_warning(2, expected, actual.as_ref(), message);
      return;
    }
    // Unlike a fresh polymorphic function call, a write cannot specialize an
    // existing reference's type variables, nor assume an unrelated input T is
    // the reference's concrete payload type. Identical variables need no binding.
    let mut bindings = HashMap::new();
    if actual.compatible_with_bindings(expected, &mut bindings) && !bindings.is_empty() {
      ctx.emit_warning(2, expected, actual.as_ref(), message);
      return;
    }
  }
  check_arg_types_loop(ctx, message);
}

/// Check argument types when calling a local variable with a known Fn type.
pub(crate) fn check_local_fn_call_arg_types(
  head_form: &Calcit,
  local: &CalcitLocal,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  call_info: &CallTypeCheckInfo<'_>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  let local_type = if matches!(*local.type_info, CalcitTypeAnnotation::Dynamic) {
    match scope_types.get(&local.sym) {
      Some(t) => t.as_ref(),
      None => return,
    }
  } else {
    &*local.type_info
  };

  let Some(fn_annot) = local_type.resolve_to_fn() else {
    return;
  };

  // Calling a parameter of the current function, such as a `d!` callback,
  // tells what that parameter's own parameters receive.
  // A `let`, pattern or nested `fn` that rebinds the name is another binding.
  let _broad_slot_owner = scope_types
    .is_defn_parameter(&local.sym)
    .then(|| super::broad_type_evidence::defn_param_index(call_info.file_ns, call_info.def_name, &local.sym, local_type))
    .flatten()
    .and_then(|index| {
      super::broad_type_evidence::CallOwnerScope::enter(call_info.file_ns, call_info.def_name, vec![SchemaSlotStep::Arg(index)])
    });
  check_resolved_fn_call_arg_types(head_form, &fn_annot, &local.sym, args, scope_types, call_info, check_warnings);
}

/// Apply the ordinary call contract to either a local or a computed function.
pub(crate) fn check_resolved_fn_call_arg_types(
  head_form: &Calcit,
  fn_annot: &crate::calcit::CalcitFnTypeAnnotation,
  display_name: &str,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  call_info: &CallTypeCheckInfo<'_>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  if check_fn_call_arity(head_form, fn_annot, args, call_info, "E_LOCAL_FN_ARG_TYPE_MISMATCH", check_warnings) {
    return;
  }
  if fn_annot.arg_types.is_empty() && fn_annot.rest_type.is_none() {
    return;
  }

  let expected_types = expected_types_with_rest(&fn_annot.arg_types, fn_annot.rest_type.as_ref());

  let local_sym = display_name;
  let def_name = call_info.def_name.to_owned();
  let file_ns_owned = call_info.file_ns.to_owned();
  let ctx = CheckContext {
    head_form,
    is_core_nth: false,
    args,
    expected_types: expected_types.as_ref(),
    generics: &fn_annot.generics,
    where_bounds: fn_annot.where_bounds.as_ref(),
    scope_types,
    file_ns: call_info.file_ns,
    call_location: call_info.call_location.clone(),
    warning_code: "E_LOCAL_FN_ARG_TYPE_MISMATCH",
    check_warnings,
  };
  check_arg_types_loop(ctx, |arg_idx, expected_str, actual_str, expr_str| {
    format!(
      "[Error] calling `{local_sym}` arg {arg_idx} expects type `{expected_str}`, but got `{actual_str}` at {file_ns_owned}/{def_name}\n  Expression: ({local_sym} {expr_str})"
    )
  });
}

/// Check a known callable's range without evaluating or rewriting operands.
/// An unknown spread length is left to the existing spread proof/runtime path.
pub(super) fn check_fn_call_arity(
  head: &Calcit,
  signature: &crate::calcit::CalcitFnTypeAnnotation,
  args: &CalcitList,
  call_info: &CallTypeCheckInfo<'_>,
  warning_code: &'static str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) -> bool {
  let expanded = if args.iter().any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _))) {
    match super::type_inference::expand_literal_call_arguments(args) {
      Ok(arguments) => Some(arguments),
      Err(_) => return false,
    }
  } else {
    None
  };
  let actual_count = expanded.as_ref().unwrap_or(args).len();
  let arity = signature.call_arity();
  if actual_count >= arity.min && arity.max.is_none_or(|max| actual_count <= max) {
    return false;
  }
  let expected = match arity.max {
    None => format!("at least {}", arity.min),
    Some(max) if max != arity.min => format!("{}..={max}", arity.min),
    Some(max) => max.to_string(),
  };
  let location = call_info.call_location.clone().or_else(|| {
    let owner = super::source_location_in_namespace(head, call_info.file_ns)?;
    super::source_argument_location(head, Some(&owner))
  });
  let definition = location.as_ref().map_or(call_info.def_name, |location| location.def.as_ref());
  gen_check_warning_code_at(
    format!(
      "[Error] Function `{head}` expects {expected} args, got {actual_count} in call at {}/{}",
      call_info.file_ns, definition
    ),
    warning_code,
    call_info.file_ns,
    location,
    check_warnings,
  );
  true
}

/// Check trait method arity and reuse ordinary callable argument proof.
pub(super) fn check_method_call_arg_types(
  head: &Calcit,
  signature: &crate::calcit::CalcitFnTypeAnnotation,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  call_info: &CallTypeCheckInfo<'_>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  check_method_call_arg_types_with_declared(head, signature, None, args, scope_types, call_info, check_warnings);
}

/// Check method arity and argument/where bounds with optional declared fn schema.
pub(super) fn check_method_call_arg_types_with_declared(
  head: &Calcit,
  signature: &crate::calcit::CalcitFnTypeAnnotation,
  declared: Option<(&str, &Arc<CalcitTypeAnnotation>)>,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  call_info: &CallTypeCheckInfo<'_>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  let fixed_count = signature.arg_types.len();
  let has_rest = signature.rest_type.is_some();
  let spread = args.iter().any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)));
  let normalized = spread.then(|| super::expanded_call_contract(signature, args).ok()).flatten();
  let complete_arguments = !spread || normalized.is_some();
  let (args, signature) = normalized
    .as_ref()
    .map(|(args, signature)| (args, signature))
    .unwrap_or((args, signature));
  let arity = signature.call_arity();
  if complete_arguments && (args.len() < arity.min || arity.max.is_some_and(|max| args.len() > max)) {
    let expected = match arity.max {
      None => format!("at least {}", arity.min),
      Some(max) if max != arity.min => format!("{}..={max}", arity.min),
      Some(max) => max.to_string(),
    };
    gen_check_warning_code_at(
      format!(
        "[Error] Method `{head}` expects {expected} args (including receiver), got {} in call at {}/{}",
        args.len(),
        call_info.file_ns,
        call_info.def_name
      ),
      "E_METHOD_ARG_TYPE_MISMATCH",
      call_info.file_ns,
      call_info.call_location.clone(),
      check_warnings,
    );
    return;
  }
  if let Calcit::Method(method_name, calcit::MethodKind::Invoke(_)) = head {
    let positions = receiver_collection_value_identity_positions(method_name.as_ref(), args, scope_types);
    if !positions.is_empty() {
      let head_name = format!(".{method_name}");
      check_hashable_collection_keys(&head_name, args, &positions, scope_types, call_info, check_warnings);
    }
  }
  let expected_types = expected_types_with_rest(&signature.arg_types, signature.rest_type.as_ref());
  check_arg_types_loop_with_declared(
    CheckContext {
      head_form: head,
      is_core_nth: false,
      args,
      expected_types: &expected_types,
      generics: &signature.generics,
      where_bounds: &signature.where_bounds,
      scope_types,
      file_ns: call_info.file_ns,
      call_location: call_info.call_location.clone(),
      warning_code: "E_METHOD_ARG_TYPE_MISMATCH",
      check_warnings,
    },
    declared,
    |index, expected, actual, _| {
      let role = if has_rest && index > fixed_count { "variadic " } else { "" };
      format!(
        "[Error] Method `{head}` {role}arg {index} expects type `{expected}`, but got `{actual}` in call at {}/{}",
        call_info.file_ns, call_info.def_name
      )
    },
  );
}

/// Check user-defined function argument types against type annotations.
pub(crate) fn check_user_fn_arg_types(
  fn_info: &CalcitFn,
  head_form: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  call_info: &CallTypeCheckInfo<'_>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  if super::checked_call_contract::check_collection_update_call(fn_info, head_form, args, scope_types, call_info, check_warnings) {
    return;
  }
  let effective_schema = program::lookup_def_schema(&fn_info.def_ns, &fn_info.name);
  let schema_fn_annot = match effective_schema.as_ref() {
    CalcitTypeAnnotation::Fn(fn_annot) => Some(fn_annot.as_ref()),
    _ => None,
  };
  let selected_case = schema_fn_annot.and_then(|fn_annot| select_fn_case(fn_annot, &fn_info.def_ns, args, scope_types));

  let (fn_fixed_types, trailing_rest_type) = split_trailing_rest_type(&fn_info.arg_types);

  let expected_types = if let Some(case) = selected_case.as_deref() {
    case.arg_types.as_slice()
  } else if fn_fixed_types.is_empty() || fn_fixed_types.iter().all(|t| matches!(**t, CalcitTypeAnnotation::Dynamic)) {
    schema_fn_annot
      .map(|fn_annot| fn_annot.arg_types.as_slice())
      .unwrap_or(fn_fixed_types)
  } else {
    fn_fixed_types
  };

  let where_bounds = if let Some(case) = selected_case.as_deref() {
    case.where_bounds.as_slice()
  } else if fn_info.where_bounds.is_empty() {
    schema_fn_annot
      .map(|fn_annot| fn_annot.where_bounds.as_slice())
      .unwrap_or(fn_info.where_bounds.as_ref())
  } else {
    fn_info.where_bounds.as_ref()
  };

  let declared_rest_type = fn_info.rest_type.as_ref().or(trailing_rest_type);
  let rest_type = if let Some(case) = selected_case.as_deref() {
    case.rest_type.as_ref()
  } else {
    match declared_rest_type {
      Some(rest_type) if !matches!(rest_type.as_ref(), CalcitTypeAnnotation::Dynamic) => Some(rest_type),
      fallback => schema_fn_annot.and_then(|fn_annot| fn_annot.rest_type.as_ref()).or(fallback),
    }
  };

  let specialized_expected_types = if selected_case.is_some()
    && fn_info.def_ns.as_ref() == calcit::CORE_NS
    && let Some(contract) = resolve_checked_call_contract(&fn_info.def_ns, &fn_info.name, args, scope_types)
  {
    contract.expected_types
  } else if selected_case.is_some() {
    None
  } else {
    specialize_core_expected_types(fn_info, args, scope_types, expected_types)
  };
  let specialized_rest_type = if selected_case.is_some() {
    None
  } else {
    specialize_core_rest_type(fn_info, args, scope_types)
  };
  let effective_fixed_types = specialized_expected_types.as_deref().unwrap_or(expected_types);
  let effective_rest_type = specialized_rest_type.as_ref().or(rest_type);
  if effective_fixed_types.is_empty() && effective_rest_type.is_none() {
    return;
  }
  let expected_types = expected_types_with_rest(effective_fixed_types, effective_rest_type);
  let expected_types = expected_types
    .iter()
    .map(|expected| super::resolve_namespace_type_refs_for_body(expected.clone(), &fn_info.def_ns))
    .collect::<Vec<_>>();

  let fn_def_ns = fn_info.def_ns.clone();
  let fn_name = fn_info.name.clone();
  let _broad_slot_owner = super::broad_type_evidence::CallOwnerScope::enter(&fn_def_ns, &fn_name, vec![]);
  let equality_migration = fn_def_ns.as_ref() == crate::calcit::CORE_NS && matches!(fn_name.as_ref(), "=" | "not=" | "/=");
  let list_apply_migration = fn_def_ns.as_ref() == crate::calcit::CORE_NS && fn_name.as_ref() == "&list:apply";
  let interleave_migration = fn_def_ns.as_ref() == crate::calcit::CORE_NS && fn_name.as_ref() == "interleave";
  let def_name = call_info.def_name.to_owned();
  let file_ns_owned = call_info.file_ns.to_owned();
  let ctx = CheckContext {
    head_form,
    is_core_nth: fn_def_ns.as_ref() == calcit::CORE_NS && fn_name.as_ref() == "nth",
    args,
    expected_types: expected_types.as_ref(),
    generics: if let Some(case) = selected_case.as_deref() {
      case.generics.as_slice()
    } else if fn_info.generics.is_empty() {
      schema_fn_annot.map_or(&[], |signature| signature.generics.as_slice())
    } else {
      &fn_info.generics
    },
    where_bounds: if is_core_tuple_nth_call(fn_info, args, scope_types)
      || (effective_rest_type.is_none() && args.len() > effective_fixed_types.len())
    {
      &[]
    } else {
      where_bounds
    },
    scope_types,
    file_ns: call_info.file_ns,
    call_location: call_info.call_location.clone(),
    warning_code: "E_FN_ARG_TYPE_MISMATCH",
    check_warnings,
  };
  check_arg_types_loop(ctx, |arg_idx, expected_str, actual_str, expr_str| {
    let migration = if equality_migration {
      "\n  Migration: public equality now requires operands of one static type. Normalize both values, narrow Dynamic/FFI values with a typed adapter, validator, or assert-type, use a type predicate for category checks, or pattern-match nominal values before comparing."
    } else if list_apply_migration {
      LIST_APPLY_MIGRATION_HINT
    } else if interleave_migration {
      "\n  Migration: interleave preserves one shared element type across both inputs and the result. Normalize both lists to the same type, or declare List<Dynamic> explicitly only at a reviewed heterogeneous boundary."
    } else {
      ""
    };
    format!(
      "[Error] Function `{fn_def_ns}/{fn_name}` arg {arg_idx} expects type `{expected_str}`, but got `{actual_str}` in call at {file_ns_owned}/{def_name}\n  Expression: `{expr_str}`{migration}"
    )
  });
}

/// Check a tail call against the parameter contract of its lexical function.
pub(crate) fn check_recur_arg_types(
  args: &[Calcit],
  expected_types: &[Arc<CalcitTypeAnnotation>],
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  call_location: Option<NodeLocation>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  if args.len() != expected_types.len() || expected_types.is_empty() {
    return;
  }
  let head = Calcit::Proc(CalcitProc::Recur);
  let args = CalcitList::from(args);
  let context = CheckContext {
    head_form: &head,
    is_core_nth: false,
    args: &args,
    expected_types,
    generics: &[],
    where_bounds: &[],
    scope_types,
    file_ns,
    call_location,
    warning_code: "E_RECUR_ARG_TYPE_MISMATCH",
    check_warnings,
  };
  let message = |index, expected: &str, actual: &str, expression| {
    format!(
      "[Error] `recur` argument {index} expects type `{expected}`, but got `{actual}` in {file_ns}/{def_name}\n  Expression: `{expression}`"
    )
  };
  if super::strict_types_enabled() {
    // A tail transfer preserves its lexical instantiation; it is not a new
    // generic call. Unknown inputs cannot reuse earlier parameter evidence.
    for (index, (argument, expected)) in args.iter().zip(expected_types).enumerate() {
      let actual = resolve_type_value(argument, scope_types).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone());
      let mut bindings = HashMap::new();
      if !actual.prove_with_bindings(expected, &mut bindings).is_proven() || !bindings.is_empty() {
        context.emit_warning(index + 1, expected.as_ref(), actual.as_ref(), message);
      }
    }
  } else {
    check_arg_types_loop(context, message);
  }
}

// ---------------------------------------------------------------------------
// Return-type checking
// ---------------------------------------------------------------------------

/// Extract return type hint from processed function body.
pub(crate) fn detect_return_type_hint_from_processed_body(processed_body: &[Calcit]) -> Arc<CalcitTypeAnnotation> {
  for form in processed_body {
    if let Some(hint) = CalcitTypeAnnotation::extract_return_type_from_hint_form(form) {
      return hint;
    }
  }
  crate::calcit::DYNAMIC_TYPE.clone()
}

/// Visit literal members under their expected contracts before a lossy join.
fn collection_literal_matches(
  expr: &Calcit,
  expected: &CalcitTypeAnnotation,
  mut matches: impl FnMut(&Calcit, &CalcitTypeAnnotation) -> bool,
) -> Option<bool> {
  let Calcit::List(items) = expr else { return None };
  let mut expected = expected;
  while let CalcitTypeAnnotation::Nullable(inner, NullableOrigin::JsHost) = expected {
    expected = inner;
  }
  let union_member = expected.resolve_to_union().and_then(|union| {
    let kind = match items.first()? {
      Calcit::Proc(CalcitProc::List) => UnionMemberKind::List,
      Calcit::Proc(CalcitProc::Set) => UnionMemberKind::Set,
      Calcit::Proc(CalcitProc::Ref) => UnionMemberKind::Ref,
      Calcit::Proc(CalcitProc::NativeMap) => UnionMemberKind::Map,
      _ => return None,
    };
    union
      .checked_members()
      .ok()?
      .into_iter()
      .find(|member| member.kind == kind)
      .map(|member| member.annotation)
  });
  if let Some(member) = &union_member {
    expected = member.as_ref();
  }
  let alias_schema = matches!(expected, CalcitTypeAnnotation::TypeRef(..))
    .then(|| expected.resolve_schema_alias())
    .flatten();
  if let Some(schema) = &alias_schema {
    expected = schema.as_ref();
  }
  match (items.first(), expected) {
    (Some(Calcit::Proc(CalcitProc::List)), CalcitTypeAnnotation::List(member))
    | (Some(Calcit::Proc(CalcitProc::Set)), CalcitTypeAnnotation::Set(member)) => {
      Some(items.iter().skip(1).all(|value| matches(value, member)))
    }
    (Some(Calcit::Proc(CalcitProc::List)), CalcitTypeAnnotation::Tuple(slots)) => {
      Some(items.len() - 1 == slots.len() && items.iter().skip(1).zip(slots.iter()).all(|(value, slot)| matches(value, slot)))
    }
    (Some(Calcit::Proc(CalcitProc::Ref)), CalcitTypeAnnotation::Ref(inner, _)) if items.len() == 2 => {
      Some(matches(items.get(1).unwrap(), inner))
    }
    (Some(Calcit::Proc(CalcitProc::NativeMap)), CalcitTypeAnnotation::Map(key, value)) if (items.len() - 1).is_multiple_of(2) => Some(
      (1..items.len())
        .step_by(2)
        .all(|index| matches(items.get(index).unwrap(), key) && matches(items.get(index + 1).unwrap(), value)),
    ),
    _ => None,
  }
}

/// Reject known member contradictions without treating open evidence as proof.
pub(super) fn expression_has_known_mismatch(expr: &Calcit, expected: &CalcitTypeAnnotation, scope: &ScopeTypes) -> bool {
  fn check(expr: &Calcit, expected: &CalcitTypeAnnotation, scope: &ScopeTypes, depth: usize) -> bool {
    if depth > 128 {
      return false;
    }
    if let Some(compatible) = collection_literal_matches(expr, expected, |value, contract| !check(value, contract, scope, depth + 1)) {
      return !compatible;
    }
    resolve_type_value(expr, scope).is_some_and(|actual| {
      actual.prove_with_bindings(expected, &mut HashMap::new()).is_mismatch() && !expression_is_proven_for(expr, expected, scope, false)
    })
  }
  check(expr, expected, scope, 0)
}

/// Check independent exits and literal members before a lossy synthesized join.
/// Evidence is local to the expected contract; inferred annotations stay intact.
/// Open generic contracts continue through the existing substitution checker.
pub(super) fn expression_is_proven_for(
  expr: &Calcit,
  expected: &CalcitTypeAnnotation,
  scope: &ScopeTypes,
  async_invocation: bool,
) -> bool {
  struct ExpressionCheck {
    remaining: usize,
    contextual_calls: bool,
  }

  impl ExpressionCheck {
    /// Check one expression within the shared budget and lexical environment.
    /// Alias contracts are scoped evidence; only whole async returns adopt Promises.
    fn check<'a>(
      &mut self,
      expr: &Calcit,
      expected: &'a CalcitTypeAnnotation,
      scope: &ScopeTypes,
      aliases: &HashMap<Arc<str>, &'a CalcitTypeAnnotation>,
      async_invocation: bool,
      depth: usize,
    ) -> bool {
      if self.remaining == 0 || depth > 128 {
        return false;
      }
      self.remaining -= 1;
      if super::type_inference::expression_definitely_diverges(expr) {
        return true;
      }
      if let Calcit::Local(local) = expr
        && aliases.get(&local.sym).is_some_and(|contract| contract.is_proven_for(expected))
      {
        return true;
      }
      if let Calcit::List(items) = expr {
        match items.first() {
          Some(Calcit::Syntax(CalcitSyntax::If, _)) if matches!(items.len(), 3 | 4) => {
            // Each exit is proved under the same predicate narrowing that
            // preprocessing applied to that branch.
            let narrowing = super::extract_predicate_bindings(items.get(1).unwrap(), scope);
            let mut true_scope = scope.clone();
            if let Some((symbol, narrowed)) = narrowing.true_binding {
              true_scope.insert(symbol, narrowed);
            }
            let mut false_scope = scope.clone();
            if let Some((symbol, narrowed)) = narrowing.false_binding {
              false_scope.insert(symbol, narrowed);
            }
            return self.check(items.get(2).unwrap(), expected, &true_scope, aliases, async_invocation, depth + 1)
              && self.check(
                items.get(3).unwrap_or(&Calcit::Unit),
                expected,
                &false_scope,
                aliases,
                async_invocation,
                depth + 1,
              );
          }
          Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) if items.len() >= 3 => {
            let Some(Calcit::List(pair)) = items.get(1) else { return false };
            let (Some(Calcit::Local(local)), Some(value)) = (pair.first(), pair.get(1)) else {
              return false;
            };
            // Check the initializer in its parent environment. A shadowing
            // binding replaces prior proof even when its new type is Dynamic.
            let contextual_calls = self.contextual_calls;
            let preserves_body = items
              .iter()
              .skip(2)
              .all(|form| super::condition_evidence::preserves_locals(form, scope));
            // A contextual instantiation cannot retype a stored alias after an
            // effect may have changed it. Reuse predicate evidence lifetimes.
            self.contextual_calls = contextual_calls && preserves_body;
            let proven = self.check(value, expected, scope, aliases, false, depth + 1);
            self.contextual_calls = contextual_calls;
            let mut body_aliases = if preserves_body { aliases.clone() } else { HashMap::new() };
            body_aliases.remove(&local.sym);
            if proven && preserves_body {
              body_aliases.insert(local.sym.clone(), expected);
            }
            let mut body_scope = scope.clone();
            body_scope.insert(local.sym.clone(), local.type_info.clone());
            return self.check(
              items.get(items.len() - 1).unwrap(),
              expected,
              &body_scope,
              &body_aliases,
              async_invocation,
              depth + 1,
            );
          }
          Some(Calcit::Syntax(CalcitSyntax::Match, _)) => {
            let Some(branches) = super::type_inference::preprocessed_match_branches(items) else {
              return false;
            };
            if branches.is_empty() {
              return false;
            }
            return branches.into_iter().all(|(pattern, body)| {
              let mut branch_scope = scope.clone();
              super::type_inference::bind_pattern_scope(pattern, &mut branch_scope);
              let mut branch_aliases = aliases.clone();
              let mut pending = vec![pattern];
              while let Some(node) = pending.pop() {
                match node {
                  Calcit::Local(local) => {
                    branch_aliases.remove(&local.sym);
                  }
                  Calcit::List(nodes) => pending.extend(nodes.iter()),
                  _ => {}
                }
              }
              self.check(body, expected, &branch_scope, &branch_aliases, async_invocation, depth + 1)
            });
          }
          Some(Calcit::Proc(CalcitProc::NativeNamedEnumNew)) if !async_invocation => {
            if let Some(proven) = self.check_enum_literal(items, expected, scope, aliases, depth) {
              return proven;
            }
          }
          _ => {}
        }
      }
      // A generic struct literal is proved field by field against the declared
      // applied arguments, so an empty container field keeps the return binder
      // instead of turning it into Dynamic through constructor inference.
      if let Some(proven) = self.check_struct_literal(expr, expected, scope, aliases, depth) {
        return proven;
      }
      if self.contextual_calls && self.check_generic_call(expr, expected, scope, async_invocation) {
        return true;
      }
      // Check exits before restricting generic evidence: wrappers such as if
      // and let may return empty constructors without binding member variables.
      let empty_family = matches!(
        expected,
        CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Map(_, _) | CalcitTypeAnnotation::Set(_)
      ) && super::empty_container_has_no_type_evidence(expr, expected);
      if expected.contains_type_var() && !empty_family {
        // A host-nullable return accepts nil or a payload that proves the
        // same lexical contract, without binding its generic parameters.
        let CalcitTypeAnnotation::Nullable(payload, NullableOrigin::JsHost) = expected else {
          return false;
        };
        return resolve_type_value(expr, scope).is_some_and(|actual| {
          let actual = if async_invocation {
            async_invocation_result(actual.as_ref()).unwrap_or(actual)
          } else {
            actual
          };
          matches!(actual.as_ref(), CalcitTypeAnnotation::Nil)
            || rigid_proof(&actual, expected, scope)
            || rigid_proof(&actual, payload, scope)
        });
      }
      if let Some(proven) = collection_literal_matches(expr, expected, |value, contract| {
        self.check(value, contract, scope, aliases, false, depth + 1)
      }) {
        return proven;
      }
      let Some(actual) = resolve_type_value(expr, scope) else {
        return false;
      };
      let actual = if async_invocation {
        async_invocation_result(actual.as_ref()).unwrap_or(actual)
      } else {
        actual
      };
      actual.is_proven_for(expected)
    }
  }

  impl ExpressionCheck {
    /// Instantiate only this call's binders from its result context, then
    /// recheck every input and bound before exporting any result evidence.
    fn check_generic_call(
      &mut self,
      expr: &Calcit,
      expected: &CalcitTypeAnnotation,
      scope: &ScopeTypes,
      async_invocation: bool,
    ) -> bool {
      let Calcit::List(items) = expr else { return false };
      let Some(signature) = items
        .first()
        .and_then(|head| resolve_type_value(head, scope))
        .and_then(|ty| ty.resolve_to_nonoptional_fn())
      else {
        return false;
      };
      if signature.generics.is_empty() || !signature.return_type.contains_type_var() {
        return false;
      }
      if !async_invocation
        && resolve_type_value(expr, scope).is_some_and(|actual| super::type_inference::is_pending_async_value(&actual))
      {
        return false;
      }
      let Ok((arguments, signature)) = super::expanded_call_contract(&signature, &items.drop_left()) else {
        return false;
      };
      let arity = signature.call_arity();
      if arguments.len() < arity.min || arity.max.is_some_and(|max| arguments.len() > max) {
        return false;
      }
      let Some(actual_types) = arguments
        .iter()
        .map(|arg| resolve_type_value(arg, scope))
        .collect::<Option<Vec<_>>>()
      else {
        return false;
      };
      let mut parameters = signature.arg_types.clone();
      parameters.extend(signature.rest_type.iter().cloned());
      parameters.push(signature.return_type.clone());
      let mut context = actual_types.clone();
      context.push(Arc::new(expected.clone()));
      let mut proof = scope.call_type_proof(&signature.generics, &parameters, &context);
      super::type_inference::prepare_generic_call_inputs(
        &mut proof,
        &signature.generics,
        &signature.arg_types,
        signature.rest_type.as_ref(),
        arguments
          .iter()
          .zip(&actual_types)
          .enumerate()
          .filter_map(|(index, (argument, actual))| {
            let parameter = signature.arg_types.get(index).or(signature.rest_type.as_ref())?;
            Some((argument, actual.as_ref(), parameter.as_ref()))
          }),
      );
      if !proof.prove(expected, &signature.return_type).is_proven() {
        return false;
      }
      for (index, actual) in actual_types.iter().enumerate() {
        let Some(parameter) = signature.arg_types.get(index).or(signature.rest_type.as_ref()) else {
          return false;
        };
        if !proof.prove(actual, parameter).is_proven() {
          return false;
        }
      }
      proof.prove_where_bounds(&signature.where_bounds, None).is_proven()
        && proof
          .result(&signature.return_type)
          .is_some_and(|actual| actual.is_proven_for(expected))
    }

    /// `None` leaves non-literals and non-generic expectations to the general proof.
    fn check_enum_literal<'a>(
      &mut self,
      items: &CalcitList,
      expected: &'a CalcitTypeAnnotation,
      scope: &ScopeTypes,
      aliases: &HashMap<Arc<str>, &'a CalcitTypeAnnotation>,
      depth: usize,
    ) -> Option<bool> {
      let args = match expected {
        CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args) if !args.is_empty() => args,
        _ => return None,
      };
      let definition = super::type_inference::resolve_enum_value(items.get(1)?, scope)?;
      if definition.generics().len() != args.len() || !definition.where_bounds().is_empty() {
        return None;
      }
      let Calcit::Tag(tag) = items.get(2)? else { return None };
      let variant = definition.find_variant(tag)?;
      if variant.arity() != items.len() - 3 {
        return Some(false);
      }
      let candidate = CalcitTypeAnnotation::Enum(Arc::new(definition.clone()), args.clone());
      if !rigid_proof(&candidate, expected, scope) {
        return None;
      }
      let bindings = definition.generics().iter().cloned().zip(args.iter().cloned()).collect();
      Some(items.iter().skip(3).zip(variant.payload_types()).all(|(value, payload)| {
        let contract = super::type_inference::resolve_enum_payload_type(&definition, payload.clone()).substitute_type_vars(&bindings);
        self.check(value, &contract, scope, aliases, false, depth + 1)
          || resolve_type_value(value, scope).is_some_and(|actual| rigid_proof(&actual, &contract, scope))
      }))
    }

    fn check_struct_literal<'a>(
      &mut self,
      expr: &Calcit,
      expected: &'a CalcitTypeAnnotation,
      scope: &ScopeTypes,
      aliases: &HashMap<Arc<str>, &'a CalcitTypeAnnotation>,
      depth: usize,
    ) -> Option<bool> {
      let Calcit::List(items) = expr else { return None };
      if !matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeStruct))) {
        return None;
      }
      let args = match expected {
        CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::TypeRef(_, args) if !args.is_empty() => args,
        _ => return None,
      };
      let prototype = super::type_inference::resolve_struct_value(items.get(1)?, scope)?;
      if prototype.struct_ref.generics.len() != args.len() {
        return None;
      }
      // Nominal identity and argument binders come from the existing relation;
      // only the field evidence below replaces the constructor's inference.
      let candidate = CalcitTypeAnnotation::Struct(prototype.struct_ref.clone(), args.clone());
      if !rigid_proof(&candidate, expected, scope) {
        return Some(false);
      }
      let values = super::type_inference::collect_struct_literal_values(items, &prototype)?;
      Some(values.iter().enumerate().all(|(index, value)| {
        let Some(field) = super::type_inference::resolve_struct_field_type_by_index(&candidate, index) else {
          return false;
        };
        self.check(value, &field, scope, aliases, false, depth + 1)
          || resolve_type_value(value, scope).is_some_and(|actual| rigid_proof(&actual, &field, scope))
      }))
    }
  }

  /// Prove without letting the expected side's binders absorb a producer type.
  fn rigid_proof(actual: &CalcitTypeAnnotation, expected: &CalcitTypeAnnotation, scope: &ScopeTypes) -> bool {
    let actual = Arc::new(actual.to_owned());
    let expected = Arc::new(expected.to_owned());
    scope
      .call_type_proof(&[], std::slice::from_ref(&expected), std::slice::from_ref(&actual))
      .prove(&actual, &expected)
      .is_proven()
  }

  ExpressionCheck {
    remaining: 16_384,
    contextual_calls: true,
  }
  .check(expr, expected, scope, &HashMap::new(), async_invocation, 0)
}

/// `set!` is the only operation that rebinds a lexical local (JS-FFI only). A
/// predicate guard says nothing about the value after such a write, so a
/// guarded branch that may write is left to the ordinary joined-type proof.
pub(super) fn may_rebind_local(expr: &Calcit) -> bool {
  match expr {
    Calcit::Symbol { sym, .. } => matches!(sym.as_ref(), "set!" | "calcit.js/set!"),
    Calcit::Import(import) => import.def.as_ref() == "set!",
    Calcit::List(items) => items.iter().any(may_rebind_local),
    Calcit::Fn { info, .. } => info.body.iter().any(may_rebind_local),
    _ => false,
  }
}

/// A kind predicate on a value typed by the function's own generic return
/// variable narrows that input inside the guarded branch, but it does not
/// instantiate the variable: after `(list? x)` with `x: 'T`, a fresh `[] |a`
/// is a list without being the list `'T` was bound to. Every exit therefore
/// still proves `'T` itself. Inside a guard, the guarded input and the local
/// aliases bound directly to it keep their identity, since preprocessing has
/// already recorded their narrowed kind on the nodes.
fn refined_generic_return_is_proven(
  expr: &Calcit,
  declared: &CalcitTypeAnnotation,
  scope: &ScopeTypes,
  identities: &HashSet<Arc<str>>,
  depth: usize,
) -> bool {
  let CalcitTypeAnnotation::TypeVar(variable) = declared else {
    return false;
  };
  if depth > 64 {
    return false;
  }
  if super::type_inference::expression_definitely_diverges(expr) {
    return true;
  }
  if let Calcit::Local(local) = expr
    && identities.contains(&local.sym)
  {
    return true;
  }
  if let Calcit::List(items) = expr {
    match items.first() {
      Some(Calcit::Syntax(CalcitSyntax::If, _)) if matches!(items.len(), 3 | 4) => {
        let condition = items.get(1).unwrap();
        let refinement = super::kind_predicate_refinement(condition, scope)
          .filter(|(symbol, _)| matches!(scope.binding_type(symbol).map(|current| current.as_ref()), Some(CalcitTypeAnnotation::TypeVar(name)) if name == variable));
        let narrowing = super::extract_predicate_bindings(condition, scope);
        let mut true_scope = scope.clone();
        if let Some((symbol, narrowed)) = narrowing.true_binding {
          true_scope.insert(symbol, narrowed);
        }
        let mut false_scope = scope.clone();
        if let Some((symbol, narrowed)) = narrowing.false_binding {
          false_scope.insert(symbol, narrowed);
        }
        let true_branch = items.get(2).unwrap();
        if refinement.is_some() && may_rebind_local(true_branch) {
          return false;
        }
        let true_proven = match refinement {
          Some((symbol, _)) => {
            let mut guarded = identities.clone();
            guarded.insert(symbol);
            refined_generic_return_is_proven(true_branch, declared, &true_scope, &guarded, depth + 1)
          }
          None => refined_generic_return_is_proven(true_branch, declared, &true_scope, identities, depth + 1),
        };
        return true_proven
          && refined_generic_return_is_proven(items.get(3).unwrap_or(&Calcit::Unit), declared, &false_scope, identities, depth + 1);
      }
      Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) if items.len() >= 3 => {
        if let Some(Calcit::List(pair)) = items.get(1)
          && let Some(Calcit::Local(local)) = pair.first()
        {
          // A binding only adds lexical evidence; the tail still owes the proof.
          // It keeps identity only when bound directly to an identity local,
          // and otherwise shadows any outer identity of the same name.
          let mut body_identities = identities.clone();
          body_identities.remove(&local.sym);
          if let Some(Calcit::Local(source)) = pair.get(1)
            && identities.contains(&source.sym)
          {
            body_identities.insert(local.sym.clone());
          }
          let mut body_scope = scope.clone();
          body_scope.insert(local.sym.clone(), local.type_info.clone());
          return refined_generic_return_is_proven(
            items.get(items.len() - 1).unwrap(),
            declared,
            &body_scope,
            &body_identities,
            depth + 1,
          );
        }
      }
      _ => {}
    }
  }
  // An unguarded exit keeps the variable rigid, as the independent return
  // proof does: a producer type must not bind the declared variable.
  resolve_type_value(expr, scope).is_some_and(|actual| {
    scope
      .call_type_proof(
        &[],
        std::slice::from_ref(&Arc::new(declared.to_owned())),
        std::slice::from_ref(&actual),
      )
      .prove(&actual, declared)
      .is_proven()
  })
}

/// A callback whose final expression is a `[]` literal of the expected tuple
/// arity returns that tuple positionally, e.g. `fn (pair) ([] k v)` passed to
/// `&map:map` proves `Tuple K2 V2` instead of the joined `List`. Only the
/// return slot changes; parameters keep their inferred types (#2561).
pub(super) fn callback_tail_tuple_evidence(
  arg: &Calcit,
  actual_type: &Arc<CalcitTypeAnnotation>,
  expected_type: &CalcitTypeAnnotation,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let (CalcitTypeAnnotation::Fn(expected), CalcitTypeAnnotation::Fn(actual), Calcit::List(callback)) =
    (expected_type, actual_type.as_ref(), arg)
  else {
    return None;
  };
  if !matches!(callback.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _)))
    || !matches!(
      actual.return_type.as_ref(),
      CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Dynamic
    )
  {
    return None;
  }
  let return_type = callback_tail_tuple(arg, expected.return_type.as_ref(), scope_types)?;
  let mut signature = actual.as_ref().clone();
  signature.return_type = return_type;
  Some(Arc::new(CalcitTypeAnnotation::Fn(Arc::new(signature))))
}

/// Positional tuple evidence for an unhinted callback literal's final `[]`
/// expression.
pub(super) fn callback_tail_tuple(
  callback: &Calcit,
  expected_return: &CalcitTypeAnnotation,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let Calcit::List(callback) = callback else { return None };
  if !matches!(callback.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) {
    return None;
  }
  // A `hint-fn` signature declares the return type explicitly; keep it so the
  // contract check can still report e.g. `-> List Dynamic` against a Tuple.
  // Preprocessing also inserts generated hints, which do not count.
  let explicit_hint = |form: &Calcit| matches!(form, Calcit::List(items) if matches!(items.call_kind(), crate::calcit::CalcitCallKind::TypedFnHint(_, false)));
  if callback.iter().skip(3).any(explicit_hint) {
    return None;
  }
  let tail = callback
    .iter()
    .skip(3)
    .filter(|form| !crate::builtins::syntax::is_function_metadata_hint(form))
    .last()?;
  tuple_literal_evidence(result_tail(tail), expected_return, scope_types)
}

/// Positional tuple evidence for an expression (unwrapping `&let` chains)
/// checked against an expected `Tuple` return type.
pub(super) fn body_tail_tuple_evidence(
  expr: &Calcit,
  expected_return: &CalcitTypeAnnotation,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  tuple_literal_evidence(result_tail(expr), expected_return, scope_types)
}

/// The expression whose value a `&let` chain returns, so
/// `let[] (k v) pair $ [] k v` still exposes its final pair literal.
fn result_tail(mut expr: &Calcit) -> &Calcit {
  while let Calcit::List(items) = expr
    && matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)))
    && items.len() > 2
    && let Some(last) = items.get(items.len() - 1)
  {
    expr = last;
  }
  expr
}

/// Positional tuple evidence for a returned value whose declared type carries
/// a tuple: a `[]` literal against `Tuple`, a callback literal against
/// `Fn (..) (-> (Tuple ..))`, or a list `map` with such a callback against
/// `List (Tuple ..)` (#2645).
fn return_tail_tuple_evidence(
  expr: &Calcit,
  actual_type: &Arc<CalcitTypeAnnotation>,
  expected: &CalcitTypeAnnotation,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  // A plain alias such as `Vec3` for `Tuple Number Number Number` checks as
  // the schema it names.
  let alias_schema = matches!(expected, CalcitTypeAnnotation::TypeRef(..))
    .then(|| expected.resolve_schema_alias())
    .flatten();
  let expected = alias_schema.as_deref().unwrap_or(expected);
  match expected {
    CalcitTypeAnnotation::Tuple(_) => tuple_literal_evidence(expr, expected, scope_types),
    CalcitTypeAnnotation::Fn(_) => callback_tail_tuple_evidence(expr, actual_type, expected, scope_types),
    CalcitTypeAnnotation::List(item) if matches!(item.as_ref(), CalcitTypeAnnotation::Tuple(_)) => {
      if !matches!(actual_type.as_ref(), CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Dynamic) {
        return None;
      }
      let callback = list_map_callback(expr)?;
      let output = callback_tail_tuple(callback, item, scope_types)?;
      Some(Arc::new(CalcitTypeAnnotation::List(output)))
    }
    _ => None,
  }
}

/// The callback literal of a lowered list `map` call.
fn list_map_callback(expr: &Calcit) -> Option<&Calcit> {
  let Calcit::List(items) = expr else { return None };
  if items.len() != 3 {
    return None;
  }
  let is_list_map = match items.first()? {
    Calcit::Import(import) => import.ns.as_ref() == crate::calcit::CORE_NS && import.def.as_ref() == "&list:map",
    Calcit::Symbol { sym, .. } => sym.as_ref() == "&list:map",
    _ => false,
  };
  is_list_map.then(|| items.get(2)).flatten()
}

/// Check function return type matches declared return_type.
/// Positional evidence for a `[]` literal checked against a tuple, recursing
/// into nested tuple slots; other slots use ordinary inference.
fn tuple_literal_evidence(
  expr: &Calcit,
  expected: &CalcitTypeAnnotation,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let alias_schema = matches!(expected, CalcitTypeAnnotation::TypeRef(..))
    .then(|| expected.resolve_schema_alias())
    .flatten();
  let expected = alias_schema.as_deref().unwrap_or(expected);
  let (CalcitTypeAnnotation::Tuple(slots), Calcit::List(items)) = (expected, expr) else {
    return None;
  };
  if !matches!(items.first(), Some(Calcit::Proc(CalcitProc::List))) || items.len() - 1 != slots.len() {
    return None;
  }
  Some(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(
    items
      .iter()
      .skip(1)
      .zip(slots.iter())
      .map(|(item, slot)| {
        tuple_literal_evidence(item, slot, scope_types)
          .or_else(|| resolve_type_value(item, scope_types))
          .unwrap_or_else(|| crate::calcit::DYNAMIC_TYPE.clone())
      })
      .collect(),
  ))))
}

/// One value exit of a branching tail, with its own type when it has one.
struct BranchExit {
  location: Option<NodeLocation>,
  actual: Option<Arc<CalcitTypeAnnotation>>,
  proven: bool,
}

/// When an `if`/`cond`/`match` tail has no joined type, name each branch's
/// type instead of reporting the join as `unknown` (#2651). Only a tail whose
/// every value exit has a concrete type is described; an open or generic exit
/// keeps the generic unproven-return error.
fn branch_type_mismatch(
  last_expr: &Calcit,
  declared_return_type: &Arc<CalcitTypeAnnotation>,
  async_invocation: bool,
  scope_types: &ScopeTypes,
  recur_parameters: &[Arc<CalcitTypeAnnotation>],
  info: &CallTypeCheckInfo<'_>,
) -> Option<CalcitErr> {
  // A generic return keeps its relation diagnostics (E_FN_RETURN_UNPROVEN or
  // E_ERASED_GENERIC_RELATION); branch mismatch only names concrete contracts.
  if declared_return_type.contains_type_var() {
    return None;
  }
  let is_branching = |expr: &Calcit| matches!(expr, Calcit::List(items) if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::If | CalcitSyntax::Match, _))));
  if !is_branching(result_tail(last_expr)) {
    return None;
  }
  let mut exits = Vec::new();
  super::type_inference::prove_function_value_exits(last_expr, scope_types, recur_parameters, &mut |exit, scope| {
    exits.push(BranchExit {
      location: exit.get_location(),
      // An async function adopts each pending exit, so name the adopted type
      // that the proof below checks.
      actual: resolve_type_value(exit, scope).map(|actual| {
        if async_invocation {
          async_invocation_result(actual.as_ref()).unwrap_or(actual)
        } else {
          actual
        }
      }),
      proven: expression_is_proven_for(exit, declared_return_type, scope, async_invocation),
    });
    true
  })?;
  // An open or generic exit is unproven rather than mismatched.
  let concrete = |exit: &BranchExit| {
    exit
      .actual
      .as_ref()
      .is_some_and(|actual| !super::contains_dynamic_type(actual) && !actual.contains_type_var())
  };
  if exits.len() < 2 || !exits.iter().all(concrete) || exits.iter().all(|exit| exit.proven) {
    return None;
  }
  let (file_ns, def_name) = (info.file_ns, info.def_name);
  let expected = diagnostic_type_string(declared_return_type);
  let branches = exits
    .iter()
    .enumerate()
    .map(|(index, exit)| {
      let actual = diagnostic_type_string(exit.actual.as_deref().expect("every exit has a type"));
      let mark = if exit.proven { "" } else { " (does not satisfy the return type)" };
      let at = exit
        .location
        .as_ref()
        .filter(|location| location.ns.as_ref() == file_ns && location.def.as_ref() == def_name && !location.coord.is_empty())
        .map(|location| {
          let coord = location.coord.iter().map(u16::to_string).collect::<Vec<_>>().join(".");
          format!(" at code@{coord}")
        })
        .unwrap_or_default();
      format!("branch {}{at}: `{actual}`{mark}", index + 1)
    })
    .collect::<Vec<_>>()
    .join(", ");
  let first_failed = exits.iter().find(|exit| !exit.proven);
  let location = first_failed
    .and_then(|exit| exit.location.clone())
    .filter(|location| location.ns.as_ref() == file_ns && location.def.as_ref() == def_name)
    .or_else(|| last_expr.get_location())
    .or_else(|| info.call_location.clone());
  let mut error = CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!("Function `{file_ns}/{def_name}` returns `{expected}`, but its branches have no common type: {branches}"),
    "E_BRANCH_TYPE_MISMATCH",
    &crate::call_stack::CallStackList::default(),
    location,
  );
  error.hint = Some(
    "Every branch of the returned `if`/`cond`/`match` must produce the declared return type. Convert the mismatched branch, or declare a union of the branch types as the return."
      .into(),
  );
  Some(error)
}

pub(crate) fn check_function_return_type(
  fn_body: &[Calcit],
  declared_return_type: &Arc<CalcitTypeAnnotation>,
  async_invocation: bool,
  scope_types: &ScopeTypes,
  recur_parameters: Option<&[Arc<CalcitTypeAnnotation>]>,
  info: CallTypeCheckInfo<'_>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) -> Result<(), CalcitErr> {
  let file_ns = info.file_ns;
  let def_name = info.def_name;
  let qualified_return = super::resolve_namespace_type_refs_for_body(declared_return_type.clone(), file_ns);
  let declared_return_type = &qualified_return;
  if matches!(**declared_return_type, CalcitTypeAnnotation::Dynamic) {
    return Ok(());
  }

  // Generated schema hints are metadata, just as in the runtime body. Check
  // the last executable expression rather than a trailing injected hint.
  let last_expr = fn_body
    .iter()
    .rev()
    .find(|form| !crate::builtins::syntax::is_function_metadata_hint(form))
    .unwrap_or(&Calcit::Nil);

  // A proven raise exit produces no value that could violate the declaration.
  // This proves only the return obligation, never a concrete inferred value;
  // validated recur alone still cannot establish an independent return type.
  if super::type_inference::expression_definitely_diverges(last_expr) {
    return Ok(());
  }

  let actual_type = recur_parameters.map_or_else(
    || resolve_type_value(last_expr, scope_types),
    |parameters| super::type_inference::infer_function_exit_type(last_expr, scope_types, parameters),
  );
  let audit = super::REQUIRE_ASSERTION_PROOF.with(std::cell::Cell::get);
  let lexical_return = crate::calcit::type_annotation::has_lexical_type_variables(std::slice::from_ref(declared_return_type));
  let unproven = |actual: &str| {
    let location = last_expr
      .get_location()
      .filter(|location| {
        location.ns.as_ref() == file_ns
          && (location.def.as_ref() == def_name
            || info
              .call_location
              .as_ref()
              .is_some_and(|source| source.ns == location.ns && source.def == location.def))
      })
      .or_else(|| {
        // A lowered tail can lose its coordinate. The declaration still has
        // an exact source owner; never attribute its proof debt to a caller.
        program::lookup_def_code(file_ns, def_name)
          .map(|_| NodeLocation::new(Arc::from(file_ns), Arc::from(def_name), Arc::new(vec![])))
      })
      .or_else(|| info.call_location.clone());
    super::proof_provenance::attach(
      CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        format!(
          "Function `{file_ns}/{def_name}` has no independent return proof: expected `{}`, got `{actual}`; a declared return type is not a checked conversion",
          diagnostic_type_string(declared_return_type)
        ),
        "E_FN_RETURN_UNPROVEN",
        &crate::call_stack::CallStackList::default(),
        location,
      ),
      last_expr,
      scope_types,
    )
  };
  // Kind predicates refine a generic return before the lossy branch join.
  if refined_generic_return_is_proven(last_expr, declared_return_type, scope_types, &HashSet::new(), 0) {
    return Ok(());
  }
  let Some(actual_type) = actual_type else {
    // Branches may share no joined type while each one still proves the
    // declaration; reuse the same branch-wise proof as typed joins.
    let proven = expression_is_proven_for(last_expr, declared_return_type, scope_types, async_invocation);
    if (audit || lexical_return || super::strict_types_enabled())
      && !proven
      && let Some(err) = branch_type_mismatch(
        last_expr,
        declared_return_type,
        async_invocation,
        scope_types,
        recur_parameters.unwrap_or_default(),
        &info,
      )
    {
      return Err(err);
    }
    return if (audit || lexical_return) && !proven {
      Err(unproven("unknown"))
    } else {
      Ok(())
    };
  };
  // Async functions adopt a pending tail result; a synchronous function must
  // retain the pending wrapper rather than claim its logical result as a value.
  let actual_type = if async_invocation {
    async_invocation_result(actual_type.as_ref()).unwrap_or(actual_type)
  } else {
    actual_type
  };
  // A heterogeneous literal infers as a List; against a declared tuple return,
  // its positions are the evidence, so generic slots keep their binders.
  let actual_type =
    return_tail_tuple_evidence(result_tail(last_expr), &actual_type, declared_return_type, scope_types).unwrap_or(actual_type);

  // Keep unproven boundaries on the existing migration path, but never let
  // an open callable hide a definite contradiction with the return contract.
  let mut bindings = HashMap::new();
  let proof = actual_type.prove_with_bindings(declared_return_type, &mut bindings);
  // Neither another lexical variable nor a concrete producer can specialize
  // an established return binder, even outside the independent-proof workflow.
  let rigid_return = lexical_return
    || (audit
      && bindings
        .values()
        .any(|binding| !matches!(binding.as_ref(), CalcitTypeAnnotation::Dynamic)));
  let proof = if rigid_return {
    // Recheck known substitutions without granting the return schema any
    // callee inference variables. Both concrete and lexical producer types
    // must not specialize a return variable. Empty constructors and branch
    // exits can still establish the relation below without using the join.
    let mut return_proof =
      scope_types.call_type_proof(&[], std::slice::from_ref(declared_return_type), std::slice::from_ref(&actual_type));
    return_proof.prove(&actual_type, declared_return_type)
  } else {
    proof
  };
  // With recur, the joined exit type can lose the declared nullable origin;
  // prove each value exit on its own and require at least one (#2073).
  let recursive_exits_proven = || {
    recur_parameters.is_some_and(|parameters| {
      super::type_inference::prove_function_value_exits(last_expr, scope_types, parameters, &mut |exit, scope| {
        expression_is_proven_for(exit, declared_return_type, scope, async_invocation)
      })
      .is_some_and(|value_exits| value_exits > 0)
    })
  };
  let proof = if !matches!(proof, TypeProof::Proven)
    && (expression_is_proven_for(last_expr, declared_return_type, scope_types, async_invocation) || recursive_exits_proven())
  {
    TypeProof::Proven
  } else {
    proof
  };
  if rigid_return
    && matches!(proof, TypeProof::NeedsBoundary(TypeBoundaryReason::UnboundTypeVariable))
    && !free_type_variable_names(std::slice::from_ref(declared_return_type)).is_empty()
  {
    let mut error = unproven(&diagnostic_type_string(&actual_type));
    error.code = Some("E_ERASED_GENERIC_RELATION".to_owned());
    error.hint = Some("An independent return proof keeps lexical type variables rigid; a return declaration cannot specialize them using another variable or a concrete producer type. Separately declared lexical binders remain distinct even when their source names are identical.".into());
    return Err(error);
  }
  if (audit || lexical_return) && matches!(proof, TypeProof::NeedsBoundary(_)) {
    return Err(unproven(&diagnostic_type_string(actual_type.as_ref())));
  }
  let compatible = match proof {
    TypeProof::Proven => true,
    TypeProof::Mismatch => false,
    TypeProof::NeedsBoundary(_) => actual_type.compatible_with_bindings(declared_return_type, &mut bindings),
  };
  if !compatible {
    let expected_str = diagnostic_type_string(declared_return_type.as_ref());
    let actual_str = diagnostic_type_string(actual_type.as_ref());
    gen_check_warning_code_at_with_types(
      append_js_ffi_type_hint(
        format!("[Error] Function `{file_ns}/{def_name}` declares return type `{expected_str}`, but body returns `{actual_str}`"),
        declared_return_type,
        &actual_type,
      ),
      "E_FN_RETURN_TYPE_MISMATCH",
      file_ns,
      last_expr
        .get_location()
        .filter(|location| location.def.as_ref() != calcit::GENERATED_DEF)
        .or(info.call_location),
      expected_str,
      actual_str,
      check_warnings,
    );
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::calcit::{CalcitLocal, CalcitStructDef, CalcitSymbolInfo};
  use cirru_edn::EdnTag;

  fn make_local(name: &str, type_info: Arc<CalcitTypeAnnotation>) -> Calcit {
    let sym: Arc<str> = Arc::from(name);
    Calcit::Local(CalcitLocal {
      idx: CalcitLocal::track_sym(&sym),
      sym: sym.clone(),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.update"),
        at_def: Arc::from("demo"),
      }),
      location: None,
      type_info,
    })
  }

  fn make_core_fn(name: &str, arg_types: Vec<Arc<CalcitTypeAnnotation>>) -> CalcitFn {
    let arity = arg_types.len();
    CalcitFn {
      name: Arc::from(name),
      def_ns: Arc::from(calcit::CORE_NS),
      def_ref: None,
      usage: Default::default(),
      scope: Arc::new(Default::default()),
      args: Arc::new(crate::calcit::CalcitFnArgs::Args(
        (0..arity)
          .map(|idx| u16::try_from(idx).expect("test function arity should fit local indices"))
          .collect(),
      )),
      call_shape: crate::calcit::CalcitFnCallShape::fixed(arity),
      body: vec![],
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      return_type: crate::calcit::DYNAMIC_TYPE.clone(),
      arg_types,
      rest_type: None,
    }
  }

  #[test]
  fn js_nullish_exit_proof_keeps_generic_payload_rigid() {
    let payload = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("U")));
    let other = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
    let expected = CalcitTypeAnnotation::Nullable(payload.clone(), NullableOrigin::JsHost);
    let scope = ScopeTypes::new();
    assert!(expression_is_proven_for(&Calcit::Nil, &expected, &scope, false));
    assert!(expression_is_proven_for(&make_local("payload", payload), &expected, &scope, false));
    assert!(!expression_is_proven_for(&make_local("other", other), &expected, &scope, false));
    assert!(!expression_is_proven_for(&Calcit::Number(42.0), &expected, &scope, false));
  }

  #[test]
  fn js_ffi_mismatches_include_boundary_guidance() {
    let message = append_js_ffi_type_hint(
      "type mismatch".to_owned(),
      &CalcitTypeAnnotation::Number,
      &CalcitTypeAnnotation::Nullable(Arc::new(CalcitTypeAnnotation::JsObject), NullableOrigin::JsHost),
    );
    assert!(message.contains("stay opaque after JsNullish checks"));
    assert!(message.contains("unsafe-coerce"));

    let open = append_js_ffi_type_hint(
      "type mismatch".to_owned(),
      &CalcitTypeAnnotation::DynFn,
      &CalcitTypeAnnotation::JsObject,
    );
    assert!(open.contains("local with `let`"));
    assert!(open.contains("guarding an import name directly does not narrow it"));
    assert!(open.contains("not parameter, return or async contracts"));
    assert!(!open.contains("unsafe-coerce"));

    let signature =
      CalcitTypeAnnotation::from_function_parts(vec![Arc::new(CalcitTypeAnnotation::Number)], Arc::new(CalcitTypeAnnotation::Unit));
    let concrete = append_js_ffi_type_hint("type mismatch".to_owned(), &signature, &CalcitTypeAnnotation::JsObject);
    assert!(concrete.contains("concrete signature still requires"));
    assert!(!concrete.contains("unsafe-coerce"));
    let container = append_js_ffi_type_hint(
      "type mismatch".to_owned(),
      &CalcitTypeAnnotation::DynFn,
      &CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::JsObject)),
    );
    assert!(!container.contains("guard that local"));
    assert_eq!(
      append_js_ffi_type_hint(
        "type mismatch".to_owned(),
        &CalcitTypeAnnotation::DynFn,
        &CalcitTypeAnnotation::Number
      ),
      "type mismatch"
    );
  }

  #[test]
  fn diagnostic_types_preserve_container_members_and_scalar_tags() {
    let list = CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number));
    let map = CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), Arc::new(CalcitTypeAnnotation::String));

    assert_eq!(diagnostic_type_string(&list), "list<number>");
    assert_eq!(diagnostic_type_string(&map), "map<tag, string>");
    assert_eq!(diagnostic_type_string(&CalcitTypeAnnotation::Number), ":number");
  }

  #[test]
  fn generic_return_contract_still_checks_outer_shape() {
    let body = vec![Calcit::Number(1.0)];
    let expected = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Result"),
      Arc::new(vec![
        Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
        Arc::new(CalcitTypeAnnotation::String),
      ]),
    ));
    let warnings = RefCell::new(vec![]);

    check_function_return_type(
      &body,
      &expected,
      false,
      &ScopeTypes::new(),
      None,
      CallTypeCheckInfo {
        file_ns: "tests.return",
        def_name: "callback",
        call_location: None,
      },
      &warnings,
    )
    .expect("ordinary checking retains return warnings");

    let warnings = warnings.borrow();
    assert_eq!(warnings.len(), 1, "a generic payload must not erase the Result wrapper contract");
    assert_eq!(warnings[0].code(), Some("E_FN_RETURN_TYPE_MISMATCH"));
  }

  #[test]
  fn generic_return_contract_accepts_matching_wrapper() {
    let generic = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
    let expected = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![generic]),
    ));
    let actual = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
    ));
    let local = CalcitLocal {
      idx: CalcitLocal::track_sym(&Arc::from("value")),
      sym: Arc::from("value"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.return"),
        at_def: Arc::from("callback"),
      }),
      location: None,
      type_info: actual,
    };
    let mut scope_types = ScopeTypes::new();
    scope_types.insert(Arc::from("value"), local.type_info.clone());
    let warnings = RefCell::new(vec![]);

    check_function_return_type(
      &[Calcit::Local(local)],
      &expected,
      false,
      &scope_types,
      None,
      CallTypeCheckInfo {
        file_ns: "tests.return",
        def_name: "callback",
        call_location: None,
      },
      &warnings,
    )
    .expect("ordinary checking retains generic return compatibility");

    assert!(warnings.borrow().is_empty(), "matching generic wrappers should remain valid");
  }

  #[test]
  fn local_function_rest_arguments_are_checked() {
    let number = Arc::new(CalcitTypeAnnotation::Number);
    let fn_type = Arc::new(CalcitTypeAnnotation::from_function_parts(
      vec![number.clone(), Arc::new(CalcitTypeAnnotation::Variadic(number.clone()))],
      number,
    ));
    let head_form = make_local("sum", fn_type);
    let Calcit::Local(local) = &head_form else {
      unreachable!("make_local should produce a local")
    };
    let args = CalcitList::from(&[Calcit::Number(1.0), Calcit::Tag(EdnTag::new("bad"))]);
    let warnings = RefCell::new(vec![]);
    let call_info = CallTypeCheckInfo {
      file_ns: "tests.rest",
      def_name: "demo",
      call_location: None,
    };

    check_local_fn_call_arg_types(&head_form, local, &args, &ScopeTypes::new(), &call_info, &warnings);

    let warnings = warnings.borrow();
    assert_eq!(warnings.len(), 1, "typed local rest args should produce one mismatch: {warnings:?}");
    assert_eq!(warnings[0].code(), Some("E_LOCAL_FN_ARG_TYPE_MISMATCH"));
    assert!(warnings[0].message().contains("arg 2 expects type `:number`"));
  }

  #[test]
  fn specialize_dissoc_uses_collection_index_or_key_type() {
    let fn_info = make_core_fn("dissoc", vec![crate::calcit::DYNAMIC_TYPE.clone()]);
    let number = Arc::new(CalcitTypeAnnotation::Number);
    let string = Arc::new(CalcitTypeAnnotation::String);

    let list_args = CalcitList::from(&[
      make_local("items", Arc::new(CalcitTypeAnnotation::List(string.clone()))),
      Calcit::Tag(EdnTag::new("bad")),
    ]);
    let list_rest = specialize_core_rest_type(&fn_info, &list_args, &ScopeTypes::new()).expect("list dissoc should specialize");
    assert_eq!(list_rest, number);

    let map_args = CalcitList::from(&[
      make_local("counts", Arc::new(CalcitTypeAnnotation::Map(string.clone(), number))),
      Calcit::Number(0.0),
    ]);
    let map_rest = specialize_core_rest_type(&fn_info, &map_args, &ScopeTypes::new()).expect("map dissoc should specialize");
    assert_eq!(map_rest, string);
  }

  #[test]
  fn specialize_update_uses_struct_field_type_for_callback() {
    let task_struct = Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: None,
      name: EdnTag::new("Task"),
      fields: Arc::new(vec![EdnTag::new("done?")]),
      declaration_fields: None,
      field_types: Arc::new(vec![tag_annotation("bool")]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    });

    let fn_info = CalcitFn {
      name: Arc::from("update"),
      def_ns: Arc::from(calcit::CORE_NS),
      def_ref: None,
      usage: Default::default(),
      scope: Arc::new(Default::default()),
      args: Arc::new(crate::calcit::CalcitFnArgs::Args(vec![0, 1, 2])),
      call_shape: crate::calcit::CalcitFnCallShape::fixed(3),
      body: vec![],
      generics: Arc::new(vec![Arc::from("T")]),
      where_bounds: Arc::new(vec![]),
      return_type: crate::calcit::DYNAMIC_TYPE.clone(),
      arg_types: vec![
        Arc::new(CalcitTypeAnnotation::StructValue(task_struct.clone())),
        crate::calcit::DYNAMIC_TYPE.clone(),
        Arc::new(CalcitTypeAnnotation::from_function_parts(
          vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))],
          Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
        )),
      ],
      rest_type: None,
    };

    let args = CalcitList::from(&[
      make_local("task", Arc::new(CalcitTypeAnnotation::StructValue(task_struct))),
      Calcit::Tag(EdnTag::new("done?")),
      make_local(
        "not",
        Arc::new(CalcitTypeAnnotation::from_function_parts(
          vec![tag_annotation("bool")],
          tag_annotation("bool"),
        )),
      ),
    ]);

    let scope_types = ScopeTypes::new();
    let specialized = specialize_core_expected_types(&fn_info, &args, &scope_types, fn_info.arg_types.as_slice())
      .expect("update callback type should specialize from struct field");

    let CalcitTypeAnnotation::Fn(callback) = specialized[2].as_ref() else {
      panic!("specialized callback should be fn type");
    };
    assert!(matches!(callback.arg_types.as_slice(), [arg] if matches!(arg.as_ref(), CalcitTypeAnnotation::Bool)));
    assert!(matches!(callback.return_type.as_ref(), CalcitTypeAnnotation::Bool));
  }

  #[test]
  fn specialize_update_uses_collection_key_and_value_types() {
    let generic = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
    let fn_info = CalcitFn {
      name: Arc::from("update"),
      def_ns: Arc::from(calcit::CORE_NS),
      def_ref: None,
      usage: Default::default(),
      scope: Arc::new(Default::default()),
      args: Arc::new(crate::calcit::CalcitFnArgs::Args(vec![0, 1, 2])),
      call_shape: crate::calcit::CalcitFnCallShape::fixed(3),
      body: vec![],
      generics: Arc::new(vec![Arc::from("T")]),
      where_bounds: Arc::new(vec![]),
      return_type: crate::calcit::DYNAMIC_TYPE.clone(),
      arg_types: vec![
        crate::calcit::DYNAMIC_TYPE.clone(),
        crate::calcit::DYNAMIC_TYPE.clone(),
        Arc::new(CalcitTypeAnnotation::from_function_parts(vec![generic.clone()], generic)),
      ],
      rest_type: None,
    };
    let number = Arc::new(CalcitTypeAnnotation::Number);
    let string = Arc::new(CalcitTypeAnnotation::String);
    let callback = make_local(
      "identity",
      Arc::new(CalcitTypeAnnotation::from_function_parts(vec![number.clone()], number.clone())),
    );

    let list_args = CalcitList::from(&[
      make_local("items", Arc::new(CalcitTypeAnnotation::List(string.clone()))),
      Calcit::Number(0.0),
      callback.clone(),
    ]);
    let list_specialized = specialize_core_expected_types(&fn_info, &list_args, &ScopeTypes::new(), &fn_info.arg_types)
      .expect("list update should specialize");
    assert!(matches!(list_specialized[1].as_ref(), CalcitTypeAnnotation::Number));
    let CalcitTypeAnnotation::Fn(list_callback) = list_specialized[2].as_ref() else {
      panic!("list updater should be a function");
    };
    assert!(matches!(list_callback.arg_types.as_slice(), [arg] if arg == &string));
    assert_eq!(list_callback.return_type, string);

    let map_args = CalcitList::from(&[
      make_local("counts", Arc::new(CalcitTypeAnnotation::Map(string.clone(), number.clone()))),
      Calcit::Str(Arc::from("a")),
      callback,
    ]);
    let map_specialized = specialize_core_expected_types(&fn_info, &map_args, &ScopeTypes::new(), &fn_info.arg_types)
      .expect("map update should specialize");
    assert_eq!(map_specialized[1], string);
    let CalcitTypeAnnotation::Fn(map_callback) = map_specialized[2].as_ref() else {
      panic!("map updater should be a function");
    };
    assert!(matches!(map_callback.arg_types.as_slice(), [arg] if arg == &number));
    assert_eq!(map_callback.return_type, number);
  }

  #[test]
  fn specialize_get_uses_collection_key_type() {
    let fn_info = make_core_fn(
      "get",
      vec![crate::calcit::DYNAMIC_TYPE.clone(), crate::calcit::DYNAMIC_TYPE.clone()],
    );
    let number = Arc::new(CalcitTypeAnnotation::Number);
    let string = Arc::new(CalcitTypeAnnotation::String);

    let list_args = CalcitList::from(&[
      make_local("items", Arc::new(CalcitTypeAnnotation::List(string.clone()))),
      Calcit::Tag(EdnTag::new("bad")),
    ]);
    let list_specialized =
      specialize_core_expected_types(&fn_info, &list_args, &ScopeTypes::new(), &fn_info.arg_types).expect("list get should specialize");
    assert_eq!(list_specialized[1], number);

    let map_args = CalcitList::from(&[
      make_local("counts", Arc::new(CalcitTypeAnnotation::Map(string.clone(), number))),
      Calcit::Number(0.0),
    ]);
    let map_specialized =
      specialize_core_expected_types(&fn_info, &map_args, &ScopeTypes::new(), &fn_info.arg_types).expect("map get should specialize");
    assert_eq!(map_specialized[1], string);
  }

  #[test]
  fn specialize_collection_callbacks_use_member_and_pair_types() {
    let number = Arc::new(CalcitTypeAnnotation::Number);

    for fn_name in ["any?", "every?", "filter"] {
      let fn_info = make_core_fn(
        fn_name,
        vec![crate::calcit::DYNAMIC_TYPE.clone(), Arc::new(CalcitTypeAnnotation::DynFn)],
      );
      for receiver in [
        CalcitTypeAnnotation::List(number.clone()),
        CalcitTypeAnnotation::Set(number.clone()),
      ] {
        let args = CalcitList::from(&[
          make_local("items", Arc::new(receiver)),
          make_local("predicate", Arc::new(CalcitTypeAnnotation::DynFn)),
        ]);
        let specialized = specialize_core_expected_types(&fn_info, &args, &ScopeTypes::new(), &fn_info.arg_types)
          .expect("list and set predicates should specialize");
        let CalcitTypeAnnotation::Fn(predicate) = specialized[1].as_ref() else {
          panic!("collection predicate should be a function");
        };
        assert!(matches!(predicate.arg_types.as_slice(), [arg] if arg == &number));
        assert!(matches!(predicate.return_type.as_ref(), CalcitTypeAnnotation::Bool));
      }
    }

    let fn_info = make_core_fn(
      "filter",
      vec![crate::calcit::DYNAMIC_TYPE.clone(), Arc::new(CalcitTypeAnnotation::DynFn)],
    );
    let map_args = CalcitList::from(&[
      make_local(
        "entries",
        Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), number.clone())),
      ),
      make_local("predicate", Arc::new(CalcitTypeAnnotation::DynFn)),
    ]);
    let map_specialized = specialize_core_expected_types(&fn_info, &map_args, &ScopeTypes::new(), &fn_info.arg_types)
      .expect("map predicate should specialize");
    let CalcitTypeAnnotation::Fn(map_predicate) = map_specialized[1].as_ref() else {
      panic!("map filter predicate should be a function");
    };
    // Map entries reach the predicate as `Tuple K V` (#2561).
    assert!(matches!(
      map_predicate.arg_types.as_slice(),
      [arg] if matches!(arg.as_ref(), CalcitTypeAnnotation::Tuple(slots)
        if matches!(slots.as_slice(), [key, value]
          if matches!(key.as_ref(), CalcitTypeAnnotation::Tag) && matches!(value.as_ref(), CalcitTypeAnnotation::Number)))
    ));
    assert!(matches!(map_predicate.return_type.as_ref(), CalcitTypeAnnotation::Bool));

    let each_info = make_core_fn(
      "each",
      vec![crate::calcit::DYNAMIC_TYPE.clone(), Arc::new(CalcitTypeAnnotation::DynFn)],
    );
    let each_args = CalcitList::from(&[
      make_local(
        "items",
        Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number))),
      ),
      make_local("callback", Arc::new(CalcitTypeAnnotation::DynFn)),
    ]);
    let each_specialized = specialize_core_expected_types(&each_info, &each_args, &ScopeTypes::new(), &each_info.arg_types)
      .expect("each callback should specialize");
    let CalcitTypeAnnotation::Fn(each_callback) = each_specialized[1].as_ref() else {
      panic!("each callback should be a function");
    };
    assert!(matches!(each_callback.arg_types.as_slice(), [arg] if arg == &number));
    assert!(matches!(each_callback.return_type.as_ref(), CalcitTypeAnnotation::Dynamic));
  }

  #[test]
  fn specialize_map_relates_collection_members_and_callback_shapes() {
    let fn_info = make_core_fn(
      "map",
      vec![crate::calcit::DYNAMIC_TYPE.clone(), Arc::new(CalcitTypeAnnotation::DynFn)],
    );
    let number = Arc::new(CalcitTypeAnnotation::Number);

    for receiver in [
      CalcitTypeAnnotation::List(number.clone()),
      CalcitTypeAnnotation::Set(number.clone()),
    ] {
      let args = CalcitList::from(&[
        make_local("items", Arc::new(receiver)),
        make_local("mapper", Arc::new(CalcitTypeAnnotation::DynFn)),
      ]);
      let specialized = specialize_core_expected_types(&fn_info, &args, &ScopeTypes::new(), &fn_info.arg_types)
        .expect("list and set mappers should specialize");
      let CalcitTypeAnnotation::Fn(mapper) = specialized[1].as_ref() else {
        panic!("collection mapper should be a function");
      };
      assert!(matches!(mapper.arg_types.as_slice(), [arg] if arg == &number));
      assert!(matches!(mapper.return_type.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "MapOutput"));
    }

    let map_args = CalcitList::from(&[
      make_local(
        "entries",
        Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), number)),
      ),
      make_local("mapper", Arc::new(CalcitTypeAnnotation::DynFn)),
    ]);
    let map_specialized = specialize_core_expected_types(&fn_info, &map_args, &ScopeTypes::new(), &fn_info.arg_types)
      .expect("map mapper should specialize");
    let CalcitTypeAnnotation::Fn(mapper) = map_specialized[1].as_ref() else {
      panic!("map mapper should be a function");
    };
    // The mapper takes the `Tuple K V` entry and returns a `Tuple K2 V2` pair (#2561).
    assert!(matches!(
      mapper.arg_types.as_slice(),
      [arg] if matches!(arg.as_ref(), CalcitTypeAnnotation::Tuple(slots)
        if matches!(slots.as_slice(), [key, value]
          if matches!(key.as_ref(), CalcitTypeAnnotation::Tag) && matches!(value.as_ref(), CalcitTypeAnnotation::Number)))
    ));
    assert!(matches!(
      mapper.return_type.as_ref(),
      CalcitTypeAnnotation::Tuple(slots) if slots.len() == 2
    ));
  }

  #[test]
  fn collection_callback_specialization_skips_syntax_members() {
    let fn_info = make_core_fn(
      "map",
      vec![crate::calcit::DYNAMIC_TYPE.clone(), Arc::new(CalcitTypeAnnotation::DynFn)],
    );
    let args = CalcitList::from(&[
      make_local(
        "items",
        Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Syntax(Arc::new(
          calcit::MacroSyntaxType::Syntax,
        ))))),
      ),
      make_local("mapper", Arc::new(CalcitTypeAnnotation::DynFn)),
    ]);

    assert!(specialize_core_expected_types(&fn_info, &args, &ScopeTypes::new(), &fn_info.arg_types).is_none());
  }

  #[test]
  fn empty_constructor_proof_keeps_generic_members_rigid() {
    let t = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
    let scope = ScopeTypes::new();
    let families = [
      (CalcitProc::List, CalcitTypeAnnotation::List(t.clone())),
      (CalcitProc::Set, CalcitTypeAnnotation::Set(t.clone())),
      (CalcitProc::NativeMap, CalcitTypeAnnotation::Map(t.clone(), t.clone())),
    ];
    for (proc, expected) in &families {
      let empty = Calcit::from(vec![Calcit::Proc(*proc)]);
      assert!(expression_is_proven_for(&empty, expected, &scope, false));
      for (other, _) in &families {
        if other != proc {
          let wrong_family = Calcit::from(vec![Calcit::Proc(*other)]);
          assert!(!expression_is_proven_for(&wrong_family, expected, &scope, false));
        }
      }
      let open = make_local("open", Arc::new(expected.clone()));
      assert!(!expression_is_proven_for(&open, expected, &scope, false));
    }
    let list_t = CalcitTypeAnnotation::List(t.clone());
    let nonempty = Calcit::from(vec![Calcit::Proc(CalcitProc::List), Calcit::Number(1.0)]);
    assert!(!expression_is_proven_for(&nonempty, &list_t, &scope, false));
    let empty = Calcit::from(vec![Calcit::Proc(CalcitProc::List)]);
    assert!(!expression_is_proven_for(&empty, &t, &scope, false));
    let dynamic = make_local("open", Arc::new(CalcitTypeAnnotation::List(crate::calcit::DYNAMIC_TYPE.clone())));
    assert!(!expression_is_proven_for(&dynamic, &list_t, &scope, false));
  }

  #[test]
  fn empty_fold_accumulator_uses_only_same_family_callback_input() {
    let number = Arc::new(CalcitTypeAnnotation::Number);
    let string = Arc::new(CalcitTypeAnnotation::String);
    let typed_list = Arc::new(CalcitTypeAnnotation::List(number));
    let open_list = Arc::new(CalcitTypeAnnotation::List(crate::calcit::DYNAMIC_TYPE.clone()));
    let callback = Arc::new(CalcitTypeAnnotation::from_function_parts(
      vec![typed_list.clone(), string.clone()],
      typed_list.clone(),
    ));
    let expected = vec![crate::calcit::DYNAMIC_TYPE.clone(); 3];
    let args = |initial| {
      CalcitList::from(&[
        make_local("items", Arc::new(CalcitTypeAnnotation::List(string.clone()))),
        initial,
        make_local("callback", callback.clone()),
      ])
    };
    let empty_list = Calcit::from(vec![Calcit::Proc(CalcitProc::List)]);
    let specialized = specialize_collection_fold_expected_types(&args(empty_list), &ScopeTypes::new(), &expected).unwrap();
    assert_eq!(specialized[1], typed_list);
    for initial in [
      make_local("open", open_list),
      Calcit::from(vec![Calcit::Proc(CalcitProc::List), Calcit::Str(Arc::from("existing"))]),
      Calcit::from(vec![Calcit::Proc(CalcitProc::Set)]),
      Calcit::Number(0.0),
    ] {
      let original = resolve_type_value(&initial, &ScopeTypes::new()).unwrap();
      let specialized = specialize_collection_fold_expected_types(&args(initial), &ScopeTypes::new(), &expected).unwrap();
      assert_eq!(
        specialized[1], original,
        "only an empty literal of the same family supplies no conflicting element evidence"
      );
    }
  }

  #[test]
  fn specialize_collection_fold_relates_accumulator_and_members() {
    let number = Arc::new(CalcitTypeAnnotation::Number);
    let string = Arc::new(CalcitTypeAnnotation::String);
    let expected = vec![
      crate::calcit::DYNAMIC_TYPE.clone(),
      crate::calcit::DYNAMIC_TYPE.clone(),
      Arc::new(CalcitTypeAnnotation::DynFn),
    ];

    for receiver in [
      CalcitTypeAnnotation::List(string.clone()),
      CalcitTypeAnnotation::Set(string.clone()),
    ] {
      let args = CalcitList::from(&[
        make_local("items", Arc::new(receiver.clone())),
        make_local("initial", number.clone()),
        make_local("reducer", Arc::new(CalcitTypeAnnotation::DynFn)),
      ]);
      let specialized =
        specialize_collection_fold_expected_types(&args, &ScopeTypes::new(), &expected).expect("list and set folds should specialize");
      assert_eq!(specialized[0].as_ref(), &receiver);
      assert_eq!(specialized[1], number);
      let CalcitTypeAnnotation::Fn(reducer) = specialized[2].as_ref() else {
        panic!("fold reducer should be a function");
      };
      assert_eq!(reducer.arg_types.as_slice(), &[number.clone(), string.clone()]);
      assert_eq!(reducer.return_type, number);
    }

    let map_args = CalcitList::from(&[
      make_local(
        "entries",
        Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), string)),
      ),
      make_local("initial", number.clone()),
      make_local("reducer", Arc::new(CalcitTypeAnnotation::DynFn)),
    ]);
    let specialized =
      specialize_collection_fold_expected_types(&map_args, &ScopeTypes::new(), &expected).expect("map folds should specialize");
    let CalcitTypeAnnotation::Fn(reducer) = specialized[2].as_ref() else {
      panic!("map fold reducer should be a function");
    };
    assert!(matches!(
      reducer.arg_types.as_slice(),
      [accumulator, pair]
        if accumulator == &number
          && matches!(pair.as_ref(), CalcitTypeAnnotation::Tuple(items)
            if matches!(items.as_slice(), [key, value]
              if matches!(key.as_ref(), CalcitTypeAnnotation::Tag)
                && matches!(value.as_ref(), CalcitTypeAnnotation::String)))
    ));
    assert_eq!(reducer.return_type, number);
  }

  #[test]
  fn map_fold_recognizes_an_open_list_alias_in_the_callback_contract() {
    use crate::program;

    let _guard = program::lock_program_test_state();
    let ns = "tests.fold-open-pair";
    let open_list = Arc::new(CalcitTypeAnnotation::List(crate::calcit::DYNAMIC_TYPE.clone()));
    program::PROGRAM_CODE_DATA.write().unwrap().insert(
      Arc::from(ns),
      program::ProgramFileData {
        import_map: HashMap::new(),
        defs: HashMap::from([(
          Arc::from("OpenPair"),
          program::ProgramDefEntry {
            tags: Default::default(),
            code: Calcit::Nil,
            schema: open_list.clone(),
            doc: Arc::from(""),
            examples: vec![],
            ffi: None,
          },
        )]),
      },
    );
    let alias = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/OpenPair")), Arc::new(vec![])));
    let number = Arc::new(CalcitTypeAnnotation::Number);
    let map = Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), number.clone()));
    let reducer = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![number.clone(), alias], number));
    let args = CalcitList::from(&[make_local("map", map), Calcit::Number(0.0), make_local("reducer", reducer)]);
    let expected = &CalcitProc::Foldl.get_type_signature().unwrap().arg_types;
    let specialized = specialize_collection_fold_expected_types(&args, &ScopeTypes::new(), expected).unwrap();
    assert_eq!(specialized[2].as_function().unwrap().arg_types[1], open_list);
  }

  #[test]
  fn specialize_collection_sort_relates_comparator_to_members() {
    let string = Arc::new(CalcitTypeAnnotation::String);
    let receiver = Arc::new(CalcitTypeAnnotation::List(string.clone()));
    let args = CalcitList::from(&[
      make_local("items", receiver.clone()),
      make_local("comparator", Arc::new(CalcitTypeAnnotation::DynFn)),
    ]);
    let expected = CalcitProc::Sort.get_type_signature().expect("sort signature");
    let specialized = specialize_collection_sort_expected_types(&args, &ScopeTypes::new(), &expected.arg_types)
      .expect("typed list sort should specialize");
    assert_eq!(specialized[0], receiver);
    let CalcitTypeAnnotation::Fn(comparator) = specialized[1].as_ref() else {
      panic!("sort comparator should be a function");
    };
    assert_eq!(comparator.arg_types.as_slice(), &[string.clone(), string]);
    assert!(matches!(comparator.return_type.as_ref(), CalcitTypeAnnotation::Number));

    let syntax = Arc::new(CalcitTypeAnnotation::Syntax(Arc::new(calcit::MacroSyntaxType::Syntax)));
    let syntax_receiver = Arc::new(CalcitTypeAnnotation::List(syntax));
    let syntax_args = CalcitList::from(&[
      make_local("forms", syntax_receiver.clone()),
      make_local("comparator", Arc::new(CalcitTypeAnnotation::DynFn)),
    ]);
    let syntax_specialized = specialize_collection_sort_expected_types(&syntax_args, &ScopeTypes::new(), &expected.arg_types)
      .expect("Syntax list sort should restore its open comparator contract");
    assert_eq!(syntax_specialized[0], syntax_receiver);
    assert!(matches!(syntax_specialized[1].as_ref(), CalcitTypeAnnotation::DynFn));
  }

  #[test]
  fn specialize_contains_uses_collection_key_or_member_type() {
    let fn_info = make_core_fn(
      "contains?",
      vec![crate::calcit::DYNAMIC_TYPE.clone(), crate::calcit::DYNAMIC_TYPE.clone()],
    );
    let number = Arc::new(CalcitTypeAnnotation::Number);
    let string = Arc::new(CalcitTypeAnnotation::String);

    let list_args = CalcitList::from(&[
      make_local("items", Arc::new(CalcitTypeAnnotation::List(string.clone()))),
      Calcit::Tag(EdnTag::new("bad")),
    ]);
    let list_specialized = specialize_core_expected_types(&fn_info, &list_args, &ScopeTypes::new(), &fn_info.arg_types)
      .expect("list key lookup should specialize");
    assert_eq!(list_specialized[1], number);

    let map_args = CalcitList::from(&[
      make_local("counts", Arc::new(CalcitTypeAnnotation::Map(string.clone(), number.clone()))),
      Calcit::Number(0.0),
    ]);
    let map_specialized = specialize_core_expected_types(&fn_info, &map_args, &ScopeTypes::new(), &fn_info.arg_types)
      .expect("map key lookup should specialize");
    assert_eq!(map_specialized[1], string);

    let set_args = CalcitList::from(&[
      make_local("ids", Arc::new(CalcitTypeAnnotation::Set(number.clone()))),
      Calcit::Tag(EdnTag::new("bad")),
    ]);
    let set_specialized = specialize_core_expected_types(&fn_info, &set_args, &ScopeTypes::new(), &fn_info.arg_types)
      .expect("set membership should specialize");
    assert_eq!(set_specialized[1], number);
  }

  #[test]
  fn specialize_assoc_uses_collection_key_and_value_types() {
    let fn_info = make_core_fn(
      "assoc",
      vec![
        crate::calcit::DYNAMIC_TYPE.clone(),
        crate::calcit::DYNAMIC_TYPE.clone(),
        crate::calcit::DYNAMIC_TYPE.clone(),
      ],
    );
    let number = Arc::new(CalcitTypeAnnotation::Number);
    let string = Arc::new(CalcitTypeAnnotation::String);

    let list_args = CalcitList::from(&[
      make_local("items", Arc::new(CalcitTypeAnnotation::List(string.clone()))),
      Calcit::Tag(EdnTag::new("bad")),
      Calcit::Number(0.0),
    ]);
    let list_specialized = specialize_core_expected_types(&fn_info, &list_args, &ScopeTypes::new(), &fn_info.arg_types)
      .expect("list association should specialize");
    assert_eq!(list_specialized[1], number);
    assert_eq!(list_specialized[2], string);

    let map_args = CalcitList::from(&[
      make_local("counts", Arc::new(CalcitTypeAnnotation::Map(string.clone(), number.clone()))),
      Calcit::Number(0.0),
      Calcit::Tag(EdnTag::new("bad")),
    ]);
    let map_specialized = specialize_core_expected_types(&fn_info, &map_args, &ScopeTypes::new(), &fn_info.arg_types)
      .expect("map association should specialize");
    assert_eq!(map_specialized[1], string);
    assert_eq!(map_specialized[2], number);

    let task_struct = Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: None,
      name: EdnTag::new("Task"),
      fields: Arc::new(vec![EdnTag::new("done?")]),
      declaration_fields: None,
      field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::Bool)]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    });
    let struct_args = CalcitList::from(&[
      make_local("task", Arc::new(CalcitTypeAnnotation::StructValue(task_struct.clone()))),
      Calcit::Tag(EdnTag::new("done?")),
      Calcit::Number(0.0),
    ]);
    let struct_specialized = specialize_core_expected_types(&fn_info, &struct_args, &ScopeTypes::new(), &fn_info.arg_types)
      .expect("struct association should specialize from field evidence");
    assert!(matches!(struct_specialized[2].as_ref(), CalcitTypeAnnotation::Bool));

    let optional_struct_args = CalcitList::from(&[
      make_local(
        "maybe-task",
        Arc::new(CalcitTypeAnnotation::Nullable(
          Arc::new(CalcitTypeAnnotation::StructValue(task_struct)),
          NullableOrigin::Inferred,
        )),
      ),
      Calcit::Tag(EdnTag::new("done?")),
      Calcit::Bool(false),
    ]);
    assert!(
      specialize_core_expected_types(&fn_info, &optional_struct_args, &ScopeTypes::new(), &fn_info.arg_types).is_none(),
      "Option<Struct> is an Enum wrapper and must be narrowed before Struct association"
    );

    let result_enum_def = Arc::new(
      crate::calcit::CalcitEnumDef::from_struct(crate::calcit::CalcitStructValue::from_values(
        Arc::new(CalcitStructDef::from_fields(EdnTag::new("Result"), vec![EdnTag::new("ok")])),
        vec![Calcit::List(Arc::new(CalcitList::from(&[Calcit::tag("number")] as &[Calcit])))],
      ))
      .expect("build Result enum"),
    );
    let enum_args = CalcitList::from(&[
      make_local("result", Arc::new(CalcitTypeAnnotation::EnumValue(result_enum_def))),
      Calcit::Tag(EdnTag::new("bad")),
      Calcit::Number(0.0),
    ]);
    let enum_specialized = specialize_core_expected_types(&fn_info, &enum_args, &ScopeTypes::new(), &fn_info.arg_types)
      .expect("enum association should specialize its payload index");
    assert!(matches!(enum_specialized[1].as_ref(), CalcitTypeAnnotation::Number));
  }
}
