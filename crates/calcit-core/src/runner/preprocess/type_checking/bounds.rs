use std::collections::HashMap;
use std::sync::Arc;

use super::super::checked_call_contract::{resolve_checked_call_contract, select_fn_case};
use super::super::{ScopeTypes, gen_check_warning_code_at, resolve_type_value};
use super::*;
use crate::calcit::type_annotation::CallTypeProof;
use crate::calcit::{self, Calcit, CalcitFn, CalcitFnTypeAnnotation, CalcitList, CalcitProc, CalcitTypeAnnotation, LocatedWarning};
use crate::program;

pub(super) fn check_generic_trait_bounds(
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

pub(super) fn is_core_tuple_nth_call(fn_info: &CalcitFn, args: &CalcitList, scope_types: &ScopeTypes) -> bool {
  fn_info.def_ns.as_ref() == calcit::CORE_NS
    && fn_info.name.as_ref() == "nth"
    && args.first().and_then(|arg| resolve_type_value(arg, scope_types)).is_some_and(|ty| {
      let expanded = CalcitTypeAnnotation::expand_schema_alias(&super::super::checked_call_contract::resolve_bound_type_slot_chain(ty));
      matches!(expanded.as_ref(), CalcitTypeAnnotation::Tuple(_))
    })
}

pub(super) fn is_direct_plain_struct_update_args(op: &str, trait_ref: &str, args: &CalcitList, scope_types: &ScopeTypes) -> bool {
  args
    .first()
    .and_then(|arg| resolve_type_value(arg, scope_types))
    .map(super::super::checked_call_contract::resolve_bound_type_slot_chain)
    .is_some_and(|ty| {
      (is_direct_struct_receiver(ty.as_ref()) && !ty.has_attached_trait_impl(&calcit::CalcitTrait::new_reference(trait_ref)))
        || (op == "assoc" && ty.open_family_name() == Some("AnyStruct"))
    })
    && resolve_checked_call_contract(calcit::CORE_NS, op, args, scope_types).is_some()
}

pub(super) fn is_core_direct_struct_update_call(fn_info: &CalcitFn, args: &CalcitList, scope_types: &ScopeTypes) -> bool {
  fn_info.def_ns.as_ref() == calcit::CORE_NS
    && match fn_info.name.as_ref() {
      "update" => is_direct_plain_struct_update_args("update", "calcit.core/Updatable", args, scope_types),
      "assoc" => is_direct_plain_struct_update_args("assoc", "calcit.core/Associable", args, scope_types),
      _ => false,
    }
}

pub(super) fn is_core_public_predicate_method_call_by_name(
  op: &str,
  args: &CalcitList,
  file_ns: &str,
  scope_types: &ScopeTypes,
) -> bool {
  let has_spread = args
    .iter()
    .any(|arg| matches!(arg, Calcit::Syntax(crate::calcit::CalcitSyntax::ArgSpread, _)));
  let expanded_args;
  let effective_args = if has_spread {
    let Ok(expanded) = super::super::type_inference::expand_literal_call_arguments(args) else {
      return false;
    };
    expanded_args = expanded;
    &expanded_args
  } else {
    args
  };
  let expected_arity = if op == "empty?" { 1 } else { 2 };
  if effective_args.len() != expected_arity {
    return false;
  }
  let Some(receiver) = effective_args.first() else {
    return false;
  };
  let Some(receiver_type) = resolve_type_value(receiver, scope_types) else {
    return false;
  };
  let expanded = CalcitTypeAnnotation::expand_value_type_aliases(&receiver_type);
  if matches!(
    expanded.as_ref(),
    CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never | CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::TypeSlot(_)
  ) {
    return false;
  }
  if super::super::public_predicate_dispatch(receiver, expanded.as_ref(), op, file_ns, scope_types).is_none() {
    return false;
  }
  let trait_name = if op == "empty?" {
    "calcit.core/EmptyCheck"
  } else {
    "calcit.core/ContainsKey"
  };
  let has_custom_method = if let Some(def) = expanded.resolve_to_struct() {
    def.impls.iter().any(|imp| imp.get(op).is_some())
  } else if let Some(def) = expanded.resolve_to_enum() {
    def.impls().iter().any(|imp| imp.get(op).is_some())
  } else {
    false
  };
  has_custom_method || !expanded.satisfies_trait_bound(&calcit::CalcitTrait::new_reference(trait_name))
}

pub(super) fn is_core_public_predicate_method_call(
  fn_info: &CalcitFn,
  args: &CalcitList,
  file_ns: &str,
  scope_types: &ScopeTypes,
) -> bool {
  if fn_info.def_ns.as_ref() != calcit::CORE_NS {
    return false;
  }
  match fn_info.name.as_ref() {
    "empty?" | "contains?" => is_core_public_predicate_method_call_by_name(fn_info.name.as_ref(), args, file_ns, scope_types),
    _ => false,
  }
}

pub(in super::super::super) fn check_fn_where_bounds(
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
  // Direct plain-Struct `update` is checked via its field-dependent contract in
  // `checked_call_contract.rs` rather than a generic `Updatable` impl.
  if is_core_tuple_nth_call(fn_info, args, scope_types)
    || is_core_direct_struct_update_call(fn_info, args, scope_types)
    || is_core_public_predicate_method_call(fn_info, args, call_info.file_ns, scope_types)
  {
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
    param_names: Some(&fn_info.args),
    generics,
    where_bounds,
    scope_types,
    file_ns: call_info.file_ns,
    call_location: call_info.call_location.clone(),
    warning_code: "E_FN_ARG_TYPE_MISMATCH",
    check_warnings,
  };
  check_generic_trait_bounds_with_declared(&ctx, bindings, Some((&fn_info.def_ns, &declared)));
}

pub(in super::super::super) fn check_enum_method_where_bounds(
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
    param_names: None,
    generics: &signature.generics,
    where_bounds: &signature.where_bounds,
    scope_types,
    file_ns: call_info.file_ns,
    call_location: call_info.call_location.clone(),
    warning_code: "E_FN_ARG_TYPE_MISMATCH",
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
    | (CalcitTypeAnnotation::Nullable(a), CalcitTypeAnnotation::Nullable(e))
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

pub(super) fn bound_solely_by_never(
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

pub(super) fn check_generic_trait_bounds_with_declared(
  ctx: &CheckContext<'_>,
  bindings: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  declared: Option<(&str, &Arc<CalcitTypeAnnotation>)>,
) {
  check_generic_trait_bounds_with_proof_and_declared(ctx, bindings, None, declared, false);
}

pub(super) fn check_generic_trait_bounds_with_proof_and_declared(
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
        let expanded =
          CalcitTypeAnnotation::expand_schema_alias(&super::super::checked_call_contract::resolve_bound_type_slot_chain(ty));
        matches!(expanded.as_ref(), CalcitTypeAnnotation::Tuple(_))
      })
  {
    return;
  }
  // Direct plain-Struct `update` / `assoc` are checked via field-dependent contracts in
  // `checked_call_contract.rs` rather than generic `Updatable` / `Associable` impls.
  let core_struct_op = match ctx.head_form {
    Calcit::Import(import) if import.ns.as_ref() == calcit::CORE_NS => match import.def.as_ref() {
      "update" => Some(("update", "calcit.core/Updatable")),
      "assoc" => Some(("assoc", "calcit.core/Associable")),
      _ => None,
    },
    Calcit::Fn { info, .. } if info.def_ns.as_ref() == calcit::CORE_NS => match info.name.as_ref() {
      "update" => Some(("update", "calcit.core/Updatable")),
      "assoc" => Some(("assoc", "calcit.core/Associable")),
      _ => None,
    },
    _ => None,
  };
  if let Some((op, trait_ref)) = core_struct_op
    && is_direct_plain_struct_update_args(op, trait_ref, ctx.args, ctx.scope_types)
  {
    return;
  }
  let core_predicate_op = match ctx.head_form {
    Calcit::Import(import) if import.ns.as_ref() == calcit::CORE_NS => match import.def.as_ref() {
      "empty?" => Some("empty?"),
      "contains?" => Some("contains?"),
      _ => None,
    },
    Calcit::Fn { info, .. } if info.def_ns.as_ref() == calcit::CORE_NS => match info.name.as_ref() {
      "empty?" => Some("empty?"),
      "contains?" => Some("contains?"),
      _ => None,
    },
    _ => None,
  };
  if let Some(op) = core_predicate_op
    && is_core_public_predicate_method_call_by_name(op, ctx.args, ctx.file_ns, ctx.scope_types)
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
    super::super::type_inference::prepare_generic_call_inputs(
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
          let expected = signature.expected_arg_type(index)?;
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
