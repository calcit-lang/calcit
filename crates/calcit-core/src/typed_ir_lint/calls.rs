//! Direct call, `try`/`catch`, spread call, and data-shape intrinsic verification.

use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;

use crate::calcit::{CORE_NS, CalcitProc, CalcitTypeAnnotation, FnOpenReason};
use crate::typed_ir::{TypedDefKind, TypedExpr, TypedExprKind, TypedFn, TypedLiteral};

use super::defs::FnVerifyCtx;
use super::env::CoreLintEnv;
use super::methods::{check_fn_signature_call, join_homogeneous_elements, verify_method_call};
use super::procs::{check_proc_type_signature_args, verify_proc_call};
use super::stdlib::CORE_STDLIB_INDEX;
use super::subtype::{contains_dynamic_type, fn_type_from_typed_fn};
use super::{CoreLintError, CoreLintErrorKind};

/// When `func` is exactly `(fn (a b ...) (proc a b ...))` and the proc accepts fewer arguments
/// than the wrapper declares, return the proc's runtime arity.
pub(super) fn proc_forwarder_arity(func: &TypedFn) -> Option<crate::calcit::ProcArity> {
  if func.rest_param.is_some() || func.body.len() != 1 {
    return None;
  }
  let TypedExprKind::CallProc { proc, args } = &func.body[0].kind else {
    return None;
  };
  if args.len() != func.params.len()
    || !args
      .iter()
      .zip(func.params.iter())
      .all(|(a, p)| matches!(&a.kind, TypedExprKind::Local { sym, idx } if *sym == p.sym && *idx == p.idx))
  {
    return None;
  }
  let arity = proc.arity()?;
  (arity.min < func.params.len() && arity.max.is_none_or(|max| max >= func.params.len())).then_some(crate::calcit::ProcArity {
    min: arity.min,
    max: Some(func.params.len()),
  })
}

pub(super) fn lookup_global_value_type(env: &CoreLintEnv<'_>, ns: &str, def_name: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  let found = lookup_global_value_type_raw(env, ns, def_name)?;
  // A lowered `calcit.core` builtin keeps its schema but not the proc's runtime arity
  // (optional trailing parameters); recover it from the core index.
  if ns == CORE_NS
    && let CalcitTypeAnnotation::Fn(sig) = found.as_ref()
    && sig.runtime_arity.is_none()
    && let Some(core_ty) = CORE_STDLIB_INDEX.schemas.get(&(Arc::from(ns), Arc::from(def_name)))
    && let CalcitTypeAnnotation::Fn(core_sig) = core_ty.as_ref()
    && core_sig.runtime_arity.is_some()
    && core_sig.arg_types.len() == sig.arg_types.len()
  {
    let mut sig = sig.as_ref().clone();
    sig.runtime_arity = core_sig.runtime_arity;
    return Some(Arc::new(CalcitTypeAnnotation::Fn(Arc::new(sig))));
  }
  Some(found)
}

fn def_fn_type(env: &CoreLintEnv<'_>, def: &crate::typed_ir::TypedDef, ns: &str, f: &TypedFn) -> Arc<CalcitTypeAnnotation> {
  if env.resolve_to_fn(&def.schema, ns).is_some() {
    def.schema.clone()
  } else {
    fn_type_from_typed_fn(f)
  }
}

fn has_never(tys: &[Arc<CalcitTypeAnnotation>]) -> bool {
  tys.iter().any(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Never))
}

fn spread_list_args(fixed: &[Arc<CalcitTypeAnnotation>], spread_elem: &Arc<CalcitTypeAnnotation>) -> Vec<Arc<CalcitTypeAnnotation>> {
  let mut out = fixed.to_vec();
  if !matches!(spread_elem.as_ref(), CalcitTypeAnnotation::Never) {
    out.push(spread_elem.clone());
  }
  out
}

fn concat_spread_args(fixed: &[Arc<CalcitTypeAnnotation>], tail: &[Arc<CalcitTypeAnnotation>]) -> Vec<Arc<CalcitTypeAnnotation>> {
  let mut out = Vec::with_capacity(fixed.len() + tail.len());
  out.extend(fixed.iter().cloned());
  out.extend(tail.iter().cloned());
  out
}

pub(super) fn lookup_global_value_type_raw(env: &CoreLintEnv<'_>, ns: &str, def_name: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  let key = (Arc::from(ns), Arc::from(def_name));
  if let Some(def) = env.defs.get(&key) {
    return Some(match &def.kind {
      TypedDefKind::Function(f) => def_fn_type(env, def, ns, f),
      TypedDefKind::GlobalRef { value_ty, .. } => Arc::new(CalcitTypeAnnotation::Ref(value_ty.clone(), Default::default())),
      TypedDefKind::StructDef(s) => Arc::new(CalcitTypeAnnotation::StructDef(s.clone())),
      TypedDefKind::EnumDef(e) => Arc::new(CalcitTypeAnnotation::EnumDef(e.clone())),
      TypedDefKind::TraitDef(t) => Arc::new(CalcitTypeAnnotation::trait_bound(t.clone())),
      TypedDefKind::ImplDef(_) => def.schema.clone(),
      TypedDefKind::Const(expr) => {
        if let Some(t) = env.traits.get(&format!("{ns}/{def_name}")) {
          return Some(Arc::new(CalcitTypeAnnotation::trait_bound(t.clone())));
        }
        // Prefer the verified value type when it refines the schema family
        // (e.g. `struct-def Point` for a `def PointAlias Point` declared as `StructDef`).
        if !contains_dynamic_type(&expr.ty)
          && (matches!(def.schema.as_ref(), CalcitTypeAnnotation::Dynamic) || env.is_subtype(&expr.ty, &def.schema, ns))
        {
          expr.ty.clone()
        } else if !matches!(def.schema.as_ref(), CalcitTypeAnnotation::Dynamic) {
          def.schema.clone()
        } else {
          expr.ty.clone()
        }
      }
    });
  }

  let full_name = format!("{ns}/{def_name}");
  if let Some(s) = CORE_STDLIB_INDEX.structs.get(&full_name) {
    return Some(Arc::new(CalcitTypeAnnotation::StructDef(s.clone())));
  }
  if let Some(e) = CORE_STDLIB_INDEX.enums.get(&full_name) {
    return Some(Arc::new(CalcitTypeAnnotation::EnumDef(e.clone())));
  }
  if let Some(t) = CORE_STDLIB_INDEX.traits.get(&full_name) {
    return Some(Arc::new(CalcitTypeAnnotation::trait_bound(t.clone())));
  }
  if let Some(core_ty) = CORE_STDLIB_INDEX.schemas.get(&key) {
    return Some(core_ty.clone());
  }
  if ns != CORE_NS
    && ns != "calcit.internal"
    && let Some(ext_schema) = env.external_schemas.get(&key)
  {
    return Some(ext_schema.clone());
  }
  None
}

#[derive(Clone, Copy)]
pub(super) struct CallLintArgs<'a> {
  pub(super) raw_args: Option<&'a [TypedExpr]>,
  pub(super) arg_tys: &'a [Arc<CalcitTypeAnnotation>],
  pub(super) scope: &'a HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
}

fn check_spread_return_type(
  ctx: &FnVerifyCtx<'_, '_>,
  synth_ret: Arc<CalcitTypeAnnotation>,
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  label: &str,
  allow_unresolved_fallback: bool,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if allow_unresolved_fallback && (contains_dynamic_type(&synth_ret) || synth_ret.contains_type_var()) {
    return Some(expected_ret_hint.clone());
  }
  if !ctx.check_subtype(errors, &synth_ret, expected_ret_hint, || {
    format!(
      "{label} synthesizes `{}`, expected `{}`",
      synth_ret.to_brief_string(),
      expected_ret_hint.to_brief_string()
    )
  }) {
    return None;
  }
  Some(synth_ret)
}

/// Structural IR invariant check for `calcit.core/update`.
/// Detailed `Updatable` / struct / enum / Map / List / Tuple key-slot-callback contracts
/// are enforced once during preprocess (`checked_call_contract::check_collection_update_call`).
fn verify_update_call(
  ctx: &FnVerifyCtx<'_, '_>,
  arg_tys: &[Arc<CalcitTypeAnnotation>],
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let cb_arg = &arg_tys[2];
  let Some(cb_sig) = ctx.env.resolve_to_fn(cb_arg, ctx.ns) else {
    ctx.type_err(
      errors,
      format!("`update` expects unary callback `Fn`, got `{}`", cb_arg.to_brief_string()),
    );
    return None;
  };
  let arity = cb_sig.call_arity();
  if !ctx.check_arity(errors, "`update` callback", 1, arity.min, arity.max) {
    return None;
  }
  if !ctx.allow_decode_dyn && contains_dynamic_type(expected_ret_hint) {
    ctx.dyn_err(
      errors,
      format!(
        "`update` return type `{}` contains unsealed `Dynamic`",
        expected_ret_hint.to_brief_string()
      ),
    );
    return None;
  }
  Some(expected_ret_hint.clone())
}

pub(super) fn verify_direct_call(
  ctx: &FnVerifyCtx<'_, '_>,
  callee_ns: &str,
  callee_def: &str,
  call_args: CallLintArgs<'_>,
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let CallLintArgs { raw_args, arg_tys, .. } = call_args;
  if callee_ns == CORE_NS {
    match callee_def {
      "println" | "echo" | "eprintln" => return Some(Arc::new(CalcitTypeAnnotation::Unit)),
      "&call-spread" => {
        if let Some(TypedExprKind::ListLiteral { elements, .. }) = raw_args.and_then(|rs| rs.last()).map(|expr| &expr.kind)
          && !arg_tys.is_empty()
        {
          let mut exact_arg_tys = arg_tys.to_vec();
          let slots = Arc::new(elements.iter().map(|elem| elem.ty.clone()).collect::<Vec<_>>());
          *exact_arg_tys.last_mut().expect("non-empty arg_tys") = Arc::new(CalcitTypeAnnotation::Tuple(slots));
          return verify_call_spread_direct_call(ctx, &exact_arg_tys, expected_ret_hint, label, errors);
        }
        return verify_call_spread_direct_call(ctx, arg_tys, expected_ret_hint, label, errors);
      }
      "&assert-numeric" => {
        if !ctx.check_arity(errors, label, arg_tys.len(), 1, Some(1)) {
          return None;
        }
        if !matches!(
          ctx.env.unfold_type_alias(expected_ret_hint, ctx.ns).as_ref(),
          CalcitTypeAnnotation::Numeric(_)
        ) {
          ctx.type_err(
            errors,
            format!(
              "{label} requires a refined `Numeric` target type, got `{}`",
              expected_ret_hint.to_brief_string()
            ),
          );
          return None;
        }
        if !matches!(
          ctx.env.unfold_type_alias(&arg_tys[0], ctx.ns).as_ref(),
          CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) | CalcitTypeAnnotation::Never
        ) {
          ctx.type_err(
            errors,
            format!(
              "{label} requires a `Number` or `Numeric` operand, got `{}`",
              arg_tys[0].to_brief_string()
            ),
          );
        }
        return Some(expected_ret_hint.clone());
      }
      "&try-catch" | "&try-catch-async" => {
        return verify_try_catch_direct_call(ctx, arg_tys, expected_ret_hint, label, errors);
      }
      "&method-spread" | "&apply-proc" => {
        return verify_spread_intrinsic_direct_call(ctx, callee_def, call_args, expected_ret_hint, label, errors);
      }
      "parse-cirru-edn-as" | "try-parse-cirru-edn-as" | "decode-map-as" | "try-decode-map-as" | "encode-map-as" => {
        return verify_data_shape_direct_call(ctx, callee_def, arg_tys, expected_ret_hint, label, errors);
      }
      "contains-field?" | "contains-index?" => {
        if arg_tys.len() != 2 {
          ctx.arity_err(errors, format!("{label} expects 2 arguments, got {}", arg_tys.len()));
          return None;
        }
        if callee_def == "contains-field?" {
          if !arg_tys[0].is_any_struct_family() && ctx.env.resolve_struct(&arg_tys[0], ctx.ns).is_none() {
            ctx.type_err(
              errors,
              format!("`contains-field?` expects struct receiver, got `{}`", arg_tys[0].to_brief_string()),
            );
          }
          ctx.check_subtype(errors, &arg_tys[1], &CalcitTypeAnnotation::Tag, || {
            format!("`contains-field?` expects `Tag` field key, got `{}`", arg_tys[1].to_brief_string())
          });
        } else {
          ctx.check_subtype(errors, &arg_tys[1], &CalcitTypeAnnotation::Number, || {
            format!("`contains-index?` expects `Number` index, got `{}`", arg_tys[1].to_brief_string())
          });
        }
        return Some(Arc::new(CalcitTypeAnnotation::Bool));
      }
      "update" if arg_tys.len() == 3 => return verify_update_call(ctx, arg_tys, expected_ret_hint, errors),
      "includes?"
        if arg_tys.len() == 2
          && matches!(
            ctx.env.unfold_type_alias(&arg_tys[0], ctx.ns).as_ref(),
            CalcitTypeAnnotation::Tuple(_)
          ) =>
      {
        // Membership in a heterogeneous tuple is an open value comparison, like `&=`.
        if !ctx.allow_decode_dyn && (contains_dynamic_type(&arg_tys[0]) || contains_dynamic_type(&arg_tys[1])) {
          ctx.dyn_err(
            errors,
            format!(
              "`includes?` compares unsealed dynamic operands `{}` and `{}`",
              arg_tys[0].to_brief_string(),
              arg_tys[1].to_brief_string()
            ),
          );
        }
        return Some(Arc::new(CalcitTypeAnnotation::Bool));
      }
      _ => {}
    }
  }

  let key = (Arc::from(callee_ns), Arc::from(callee_def));
  if let Some(def) = ctx.env.defs.get(&key) {
    let fn_ty = match &def.kind {
      TypedDefKind::Function(f) => def_fn_type(ctx.env, def, callee_ns, f),
      TypedDefKind::Const(c) => c.ty.clone(),
      _ => {
        ctx.type_err(
          errors,
          format!("{label} targets non-callable definition `{callee_ns}/{callee_def}`"),
        );
        return None;
      }
    };
    let Some(fn_sig) = ctx.env.resolve_to_fn(&fn_ty, callee_ns) else {
      ctx.type_err(
        errors,
        format!(
          "{label} callee `{callee_ns}/{callee_def}` does not have a `Fn` schema (`{}`)",
          fn_ty.to_brief_string()
        ),
      );
      return None;
    };
    return check_fn_signature_call(ctx, &fn_sig, None, false, arg_tys, expected_ret_hint, label, errors);
  }

  if (callee_ns == CORE_NS || callee_ns == "calcit.internal")
    && let Ok(proc) = CalcitProc::from_str(callee_def)
    && proc.has_type_signature()
  {
    return verify_proc_call(ctx, proc, call_args, expected_ret_hint, label, errors);
  }

  let Some(core_schema) = CORE_STDLIB_INDEX.schemas.get(&key) else {
    if callee_ns != CORE_NS
      && callee_ns != "calcit.internal"
      && let Some(ext_schema) = ctx.env.external_schemas.get(&key)
      && let Some(ext_fn_sig) = ctx.env.resolve_to_fn(ext_schema, callee_ns)
      && (!contains_dynamic_type(ext_schema)
        || (ctx.js_target_mode
          && ext_fn_sig.open_reason.0 == Some(FnOpenReason::Decode)
          && !contains_dynamic_type(&ext_fn_sig.return_type)))
    {
      return check_fn_signature_call(ctx, &ext_fn_sig, None, false, arg_tys, expected_ret_hint, label, errors);
    }
    ctx.err(
      errors,
      CoreLintErrorKind::UnresolvedGlobal,
      format!("unresolved direct call target `{callee_ns}/{callee_def}`"),
    );
    return None;
  };
  let Some(fn_sig) = ctx.env.resolve_to_fn(core_schema, CORE_NS) else {
    ctx.type_err(
      errors,
      format!(
        "{label} stdlib entry `{callee_ns}/{callee_def}` is not a callable function (`{}`)",
        core_schema.to_brief_string()
      ),
    );
    return None;
  };

  let checked_ret = check_fn_signature_call(ctx, &fn_sig, None, true, arg_tys, expected_ret_hint, label, errors)?;
  if callee_ns == CORE_NS
    && let CalcitTypeAnnotation::List(elem_ty) = ctx.env.unfold_type_alias(&checked_ret, ctx.ns).as_ref()
  {
    let homo_len = |ty: &Arc<CalcitTypeAnnotation>| match ctx.env.unfold_type_alias(ty, ctx.ns).as_ref() {
      CalcitTypeAnnotation::Tuple(slots) if CalcitTypeAnnotation::homogeneous_tuple_item(slots).is_some() => Some(slots.len()),
      _ => None,
    };
    let out_len = match callee_def {
      "map" | "&list:map" | "map-indexed" if arg_tys.len() == 2 => homo_len(&arg_tys[0]),
      "zip-with" if arg_tys.len() == 3 => homo_len(&arg_tys[0]).zip(homo_len(&arg_tys[1])).map(|(a, b)| a.min(b)),
      _ => None,
    };
    if let Some(len) = out_len {
      return Some(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![elem_ty.clone(); len]))));
    }
  }
  Some(checked_ret)
}

pub(super) fn verify_try_catch_direct_call(
  ctx: &FnVerifyCtx<'_, '_>,
  arg_tys: &[Arc<CalcitTypeAnnotation>],
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if !ctx.check_arity(errors, label, arg_tys.len(), 2, Some(2)) {
    return None;
  }
  if contains_dynamic_type(expected_ret_hint) {
    ctx.dyn_err(
      errors,
      format!(
        "{label} return type `{}` contains unsealed `Dynamic`",
        expected_ret_hint.to_brief_string()
      ),
    );
    return None;
  }
  let Some(thunk_sig) = arg_tys[0].resolve_to_fn() else {
    ctx.type_err(
      errors,
      format!("{label} body thunk must have `Fn` type, got `{}`", arg_tys[0].to_brief_string()),
    );
    return None;
  };
  if !thunk_sig.arg_types.is_empty() {
    ctx.arity_err(
      errors,
      format!("{label} body thunk must take 0 arguments, got {}", thunk_sig.arg_types.len()),
    );
    return None;
  }
  // A diverging handler factory (e.g. `raise`) is only evaluated on failure and never returns.
  if matches!(ctx.env.unfold_type_alias(&arg_tys[1], ctx.ns).as_ref(), CalcitTypeAnnotation::Never) {
    return Some(thunk_sig.return_type.clone());
  }
  let Some(handler_sig) = arg_tys[1].resolve_to_fn() else {
    ctx.type_err(
      errors,
      format!("{label} handler must have `Fn` type, got `{}`", arg_tys[1].to_brief_string()),
    );
    return None;
  };
  let handler_ret = check_fn_signature_call(
    ctx,
    &handler_sig,
    None,
    false,
    &[Arc::new(CalcitTypeAnnotation::String)],
    expected_ret_hint,
    &format!("{label} handler"),
    errors,
  )?;
  let body_ret = &thunk_sig.return_type;
  if let Some(joined) = ctx.env.join_types(body_ret, &handler_ret, ctx.ns)
    && !contains_dynamic_type(&joined)
  {
    return Some(joined);
  }
  if !contains_dynamic_type(body_ret)
    && !contains_dynamic_type(&handler_ret)
    && ctx.env.is_subtype(body_ret, expected_ret_hint, ctx.ns)
    && ctx.env.is_subtype(&handler_ret, expected_ret_hint, ctx.ns)
  {
    return Some(expected_ret_hint.clone());
  }
  ctx.type_err(
    errors,
    format!(
      "incompatible `try` body (`{}`) and handler (`{}`) return types",
      body_ret.to_brief_string(),
      handler_ret.to_brief_string()
    ),
  );
  None
}

pub(super) fn verify_call_spread_direct_call(
  ctx: &FnVerifyCtx<'_, '_>,
  arg_tys: &[Arc<CalcitTypeAnnotation>],
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if !ctx.check_arity(errors, label, arg_tys.len(), 2, None) {
    return None;
  }
  let (callee_ty, fixed_args, spread_ty) = (&arg_tys[0], &arg_tys[1..arg_tys.len() - 1], &arg_tys[arg_tys.len() - 1]);
  let unfolded_callee = ctx.env.unfold_type_alias(callee_ty, ctx.ns);
  let expanded_spread = ctx.env.unfold_type_alias(spread_ty, ctx.ns);
  if ctx.allow_decode_dyn && (matches!(unfolded_callee.as_ref(), CalcitTypeAnnotation::Dynamic) || unfolded_callee.is_any_fn_family()) {
    if has_never(fixed_args) || matches!(expanded_spread.as_ref(), CalcitTypeAnnotation::Never) {
      return Some(Arc::new(CalcitTypeAnnotation::Never));
    }
    if matches!(
      expanded_spread.as_ref(),
      CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_) | CalcitTypeAnnotation::Dynamic
    ) {
      return Some(Arc::new(CalcitTypeAnnotation::Dynamic));
    }
    ctx.type_err(
      errors,
      format!(
        "{label} spread tail must be `List<T>` or `Tuple`, got `{}`",
        spread_ty.to_brief_string()
      ),
    );
    return None;
  }
  let Some(fn_sig) = ctx.env.resolve_to_fn(callee_ty, ctx.ns) else {
    ctx.type_err(
      errors,
      format!("{label} target must have a closed `Fn` type, got `{}`", callee_ty.to_brief_string()),
    );
    return None;
  };
  match expanded_spread.as_ref() {
    CalcitTypeAnnotation::Tuple(slots) => check_fn_signature_call(
      ctx,
      &fn_sig,
      None,
      false,
      &concat_spread_args(fixed_args, slots),
      expected_ret_hint,
      label,
      errors,
    ),
    CalcitTypeAnnotation::List(spread_elem) => {
      if !fn_sig.cases.is_empty() {
        if !fn_sig
          .cases
          .iter()
          .any(|c| c.rest_type.is_some() || fixed_args.len() <= c.arg_types.len())
        {
          ctx.arity_err(
            errors,
            format!(
              "{label} passes {} fixed argument(s), exceeding all {} overload case(s)",
              fixed_args.len(),
              fn_sig.cases.len()
            ),
          );
          return None;
        }
        return check_fn_signature_call(
          ctx,
          &fn_sig,
          None,
          false,
          &spread_list_args(fixed_args, spread_elem),
          expected_ret_hint,
          label,
          errors,
        );
      }
      if fn_sig.rest_type.is_none() && fixed_args.len() > fn_sig.arg_types.len() {
        ctx.arity_err(
          errors,
          format!(
            "{label} passes {} fixed argument(s) to function expecting at most {}",
            fixed_args.len(),
            fn_sig.arg_types.len()
          ),
        );
        return None;
      }
      // Synthesize a representative call argument list covering every remaining fixed slot
      // (and one rest slot if non-empty) and delegate to `check_fn_signature_call`.
      let mut synth_args = fixed_args.to_vec();
      let rem_fixed = fn_sig.arg_types.len().saturating_sub(fixed_args.len());
      synth_args.extend(std::iter::repeat_n(spread_elem.clone(), rem_fixed));
      if fn_sig.rest_type.is_some() && !matches!(spread_elem.as_ref(), CalcitTypeAnnotation::Never) {
        synth_args.push(spread_elem.clone());
      }
      check_fn_signature_call(ctx, &fn_sig, None, false, &synth_args, expected_ret_hint, label, errors)
    }
    _ => {
      ctx.type_err(
        errors,
        format!(
          "{label} spread tail must be `List<T>` or `Tuple`, got `{}`",
          spread_ty.to_brief_string()
        ),
      );
      None
    }
  }
}

pub(super) fn verify_spread_intrinsic_direct_call(
  ctx: &FnVerifyCtx<'_, '_>,
  callee_def: &str,
  call_args: CallLintArgs<'_>,
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let CallLintArgs { raw_args, arg_tys, scope } = call_args;
  if !ctx.check_arity(errors, label, arg_tys.len(), 2, None)
    || !ctx.check_subtype(errors, &arg_tys[0], &CalcitTypeAnnotation::String, || {
      format!(
        "{label} target name must synthesize `String`, got `{}`",
        arg_tys[0].to_brief_string()
      )
    })
  {
    return None;
  }
  let (fixed_args, spread_ty) = (&arg_tys[1..arg_tys.len() - 1], &arg_tys[arg_tys.len() - 1]);
  let expanded_spread = ctx.env.unfold_type_alias(spread_ty, ctx.ns);
  if !matches!(
    expanded_spread.as_ref(),
    CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_) | CalcitTypeAnnotation::Never
  ) {
    ctx.type_err(
      errors,
      format!(
        "{label} spread tail must be `List<T>` or `Tuple`, got `{}`",
        spread_ty.to_brief_string()
      ),
    );
    return None;
  }
  if contains_dynamic_type(expected_ret_hint) {
    ctx.dyn_err(
      errors,
      format!(
        "{label} return type `{}` contains unsealed `Dynamic`",
        expected_ret_hint.to_brief_string()
      ),
    );
    return None;
  }
  let is_method = callee_def == "&method-spread";
  let Some(target_name) = raw_args.and_then(|a| a.first()).and_then(|e| match &e.kind {
    TypedExprKind::Literal(TypedLiteral::Str(s)) => Some(s.as_ref()),
    _ => None,
  }) else {
    let kind = if is_method { "method" } else { "proc" };
    ctx.type_err(errors, format!("{label} target must be a string literal {kind} name"));
    return None;
  };
  let proc = if is_method {
    None
  } else {
    let Ok(p) = target_name.parse::<CalcitProc>() else {
      ctx.type_err(errors, format!("`&apply-proc` targets unknown proc `{target_name}`"));
      return None;
    };
    Some(p)
  };
  if has_never(fixed_args) || (is_method && matches!(expanded_spread.as_ref(), CalcitTypeAnnotation::Never)) {
    return Some(Arc::new(CalcitTypeAnnotation::Never));
  }

  match expanded_spread.as_ref() {
    CalcitTypeAnnotation::Tuple(slots) => {
      let all_args = concat_spread_args(fixed_args, slots);
      if has_never(&all_args) {
        return Some(Arc::new(CalcitTypeAnnotation::Never));
      }
      if is_method {
        let Some((recv, m_args)) = all_args.split_first() else {
          ctx.arity_err(errors, format!("{label} requires a receiver argument"));
          return None;
        };
        let synth_ret = verify_method_call(ctx, recv, target_name, m_args, expected_ret_hint, errors)?;
        return check_spread_return_type(ctx, synth_ret, expected_ret_hint, label, true, errors);
      }
      let proc = proc.expect("proc checked");
      if proc == CalcitProc::List
        && matches!(
          ctx.env.unfold_type_alias(expected_ret_hint, ctx.ns).as_ref(),
          CalcitTypeAnnotation::Tuple(_)
        )
      {
        return check_spread_return_type(
          ctx,
          Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(all_args))),
          expected_ret_hint,
          label,
          false,
          errors,
        );
      }
      let unpacked_raw: Option<Vec<TypedExpr>> = raw_args.and_then(|ra| {
        let TypedExprKind::TupleLiteral { elements } = &ra.last()?.kind else {
          return None;
        };
        (elements.len() == slots.len() && ra.len() >= 2).then(|| ra[1..ra.len() - 1].iter().chain(elements.iter()).cloned().collect())
      });
      let synth_ret = verify_proc_call(
        ctx,
        proc,
        CallLintArgs {
          raw_args: unpacked_raw.as_deref(),
          arg_tys: &all_args,
          scope,
        },
        expected_ret_hint,
        label,
        errors,
      )?;
      return check_spread_return_type(ctx, synth_ret, expected_ret_hint, label, true, errors);
    }
    CalcitTypeAnnotation::List(spread_elem) => {
      if is_method {
        if let Some((recv, prefix_m_args)) = fixed_args.split_first() {
          if contains_dynamic_type(recv) {
            ctx.dyn_err(errors, format!("{label} receiver `{}` contains `Dynamic`", recv.to_brief_string()));
            return None;
          }
          let synth_ret = verify_method_call(
            ctx,
            recv,
            target_name,
            &spread_list_args(prefix_m_args, spread_elem),
            expected_ret_hint,
            errors,
          )?;
          return check_spread_return_type(ctx, synth_ret, expected_ret_hint, label, true, errors);
        } else if matches!(spread_elem.as_ref(), CalcitTypeAnnotation::Never) {
          ctx.arity_err(errors, format!("{label} requires a receiver argument"));
          return None;
        }
        return Some(expected_ret_hint.clone());
      }
      let proc = proc.expect("proc checked");
      if let Some(max) = proc.arity().and_then(|a| a.max)
        && fixed_args.len() > max
      {
        ctx.arity_err(
          errors,
          format!(
            "{label} passes {} fixed argument(s) to `{target_name}` expecting at most {max}",
            fixed_args.len()
          ),
        );
        return None;
      }
      let candidate_args = spread_list_args(fixed_args, spread_elem);
      if matches!(proc, CalcitProc::List | CalcitProc::Set) {
        let elem = join_homogeneous_elements(ctx, label, &candidate_args, errors)?;
        let coll = Arc::new(if proc == CalcitProc::List {
          CalcitTypeAnnotation::List(elem)
        } else {
          CalcitTypeAnnotation::Set(elem)
        });
        return check_spread_return_type(ctx, coll, expected_ret_hint, label, false, errors);
      }
      if let Some(core_schema) = CORE_STDLIB_INDEX.schemas.get(&(Arc::from(CORE_NS), Arc::from(proc.as_ref())))
        && core_schema.resolve_to_fn().is_some()
        && !contains_dynamic_type(core_schema)
      {
        let spread_call_args: Vec<_> = std::iter::once(core_schema.clone())
          .chain(fixed_args.iter().cloned())
          .chain(std::iter::once(spread_ty.clone()))
          .collect();
        let synth_ret = verify_call_spread_direct_call(ctx, &spread_call_args, expected_ret_hint, label, errors)?;
        return check_spread_return_type(ctx, synth_ret, expected_ret_hint, label, true, errors);
      }
      if let Some(proc_sig) = proc.get_type_signature() {
        check_proc_type_signature_args(ctx, &proc_sig.arg_types, &candidate_args, true, label, errors);
        if !contains_dynamic_type(&proc_sig.return_type) && !proc_sig.return_type.contains_type_var() {
          return check_spread_return_type(ctx, proc_sig.return_type.clone(), expected_ret_hint, label, false, errors);
        }
      }
    }
    _ => {}
  }

  Some(expected_ret_hint.clone())
}

pub(super) fn verify_data_shape_direct_call(
  ctx: &FnVerifyCtx<'_, '_>,
  callee_def: &str,
  arg_tys: &[Arc<CalcitTypeAnnotation>],
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if !ctx.check_arity(errors, label, arg_tys.len(), 2, Some(2)) {
    return None;
  }
  if matches!(callee_def, "parse-cirru-edn-as" | "try-parse-cirru-edn-as") {
    ctx.check_subtype(errors, &arg_tys[0], &CalcitTypeAnnotation::String, || {
      format!(
        "`{callee_def}` input must synthesize `String`, got `{}`",
        arg_tys[0].to_brief_string()
      )
    });
  }
  ctx.check_subtype(errors, &arg_tys[1], &CalcitTypeAnnotation::String, || {
    format!(
      "`{callee_def}` shape descriptor must synthesize `String`, got `{}`",
      arg_tys[1].to_brief_string()
    )
  });
  if !ctx.allow_decode_dyn && contains_dynamic_type(expected_ret_hint) {
    ctx.dyn_err(
      errors,
      format!(
        "`{callee_def}` return type `{}` contains unsealed `Dynamic`",
        expected_ret_hint.to_brief_string()
      ),
    );
    return None;
  }
  Some(expected_ret_hint.clone())
}
