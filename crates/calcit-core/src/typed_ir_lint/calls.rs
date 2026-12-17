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
  CORE_STDLIB_INDEX.schemas.get(&key).cloned().or_else(|| {
    (ns != CORE_NS && ns != "calcit.internal")
      .then(|| env.external_schemas.get(&key).cloned())
      .flatten()
  })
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
  ctx
    .check_subtype_desc(errors, &synth_ret, expected_ret_hint, label)
    .then_some(synth_ret)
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
        if let Some(TypedExprKind::ListLiteral { elements, .. }) = raw_args.and_then(|rs| rs.last()).map(|e| &e.kind)
          && !arg_tys.is_empty()
        {
          let mut exact = arg_tys.to_vec();
          *exact.last_mut().expect("non-empty") = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(
            elements.iter().map(|e| e.ty.clone()).collect(),
          )));
          return verify_call_spread_direct_call(ctx, &exact, expected_ret_hint, label, errors);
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
      "&try-catch" | "&try-catch-async" => return verify_try_catch_direct_call(ctx, arg_tys, expected_ret_hint, label, errors),
      "&method-spread" | "&apply-proc" => {
        return verify_spread_intrinsic_direct_call(ctx, callee_def, call_args, expected_ret_hint, label, errors);
      }
      "parse-cirru-edn-as" | "try-parse-cirru-edn-as" | "decode-map-as" | "try-decode-map-as" | "encode-map-as" => {
        if !ctx.check_arity(errors, label, arg_tys.len(), 2, Some(2)) {
          return None;
        }
        if matches!(callee_def, "parse-cirru-edn-as" | "try-parse-cirru-edn-as") {
          ctx.check_subtype_desc(errors, &arg_tys[0], &CalcitTypeAnnotation::String, &format!("`{callee_def}` input"));
        }
        ctx.check_subtype_desc(
          errors,
          &arg_tys[1],
          &CalcitTypeAnnotation::String,
          &format!("`{callee_def}` shape descriptor"),
        );
        return (ctx.allow_decode_dyn || !contains_dynamic_type(expected_ret_hint)).then(|| expected_ret_hint.clone());
      }
      "contains-index?" => {
        if !ctx.check_arity(errors, label, arg_tys.len(), 2, Some(2)) {
          return None;
        }
        ctx.check_subtype_desc(errors, &arg_tys[1], &CalcitTypeAnnotation::Number, "`contains-index?` index");
        return Some(Arc::new(CalcitTypeAnnotation::Bool));
      }
      "update" if arg_tys.len() == 3 => {
        let Some(cb_sig) = ctx.env.resolve_to_fn(&arg_tys[2], ctx.ns) else {
          ctx.type_err(
            errors,
            format!("`update` expects unary callback `Fn`, got `{}`", arg_tys[2].to_brief_string()),
          );
          return None;
        };
        let arity = cb_sig.call_arity();
        return (ctx.check_arity(errors, "`update` callback", 1, arity.min, arity.max)
          && (ctx.allow_decode_dyn || !contains_dynamic_type(expected_ret_hint)))
        .then(|| expected_ret_hint.clone());
      }
      "includes?"
        if arg_tys.len() == 2
          && matches!(
            ctx.env.unfold_type_alias(&arg_tys[0], ctx.ns).as_ref(),
            CalcitTypeAnnotation::Tuple(_)
          ) =>
      {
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
  let is_core_ns = callee_ns == CORE_NS || callee_ns == "calcit.internal";
  if !ctx.env.defs.contains_key(&key)
    && is_core_ns
    && let Ok(proc) = CalcitProc::from_str(callee_def)
    && proc.has_type_signature()
  {
    return verify_proc_call(ctx, proc, call_args, expected_ret_hint, label, errors);
  }

  let (fn_sig, is_stdlib) = if let Some(def) = ctx.env.defs.get(&key) {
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
    let Some(sig) = ctx.env.resolve_to_fn(&fn_ty, callee_ns) else {
      ctx.type_err(
        errors,
        format!(
          "{label} callee `{callee_ns}/{callee_def}` does not have a `Fn` schema (`{}`)",
          fn_ty.to_brief_string()
        ),
      );
      return None;
    };
    (sig, false)
  } else if let Some(core_schema) = CORE_STDLIB_INDEX.schemas.get(&key) {
    let Some(sig) = ctx.env.resolve_to_fn(core_schema, CORE_NS) else {
      ctx.type_err(
        errors,
        format!(
          "{label} stdlib entry `{callee_ns}/{callee_def}` is not a callable function (`{}`)",
          core_schema.to_brief_string()
        ),
      );
      return None;
    };
    (sig, true)
  } else if !is_core_ns
    && let Some(ext_schema) = ctx.env.external_schemas.get(&key)
    && let Some(ext_fn_sig) = ctx.env.resolve_to_fn(ext_schema, callee_ns)
    && (!contains_dynamic_type(ext_schema)
      || (ctx.js_target_mode
        && ext_fn_sig.open_reason.0 == Some(FnOpenReason::Decode)
        && !contains_dynamic_type(&ext_fn_sig.return_type)))
  {
    (ext_fn_sig, false)
  } else {
    ctx.err(
      errors,
      CoreLintErrorKind::UnresolvedGlobal,
      format!("unresolved direct call target `{callee_ns}/{callee_def}`"),
    );
    return None;
  };

  let checked_ret = check_fn_signature_call(ctx, &fn_sig, None, is_stdlib, arg_tys, expected_ret_hint, label, errors)?;
  if is_stdlib
    && callee_ns == CORE_NS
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
  let (unfolded_callee, expanded_spread) = (
    ctx.env.unfold_type_alias(callee_ty, ctx.ns),
    ctx.env.unfold_type_alias(spread_ty, ctx.ns),
  );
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
  let synth_args = match expanded_spread.as_ref() {
    CalcitTypeAnnotation::Tuple(slots) => fixed_args.iter().chain(slots.iter()).cloned().collect::<Vec<_>>(),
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
        spread_list_args(fixed_args, spread_elem)
      } else {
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
        let mut args = fixed_args.to_vec();
        args.extend(std::iter::repeat_n(
          spread_elem.clone(),
          fn_sig.arg_types.len().saturating_sub(fixed_args.len()),
        ));
        if fn_sig.rest_type.is_some() && !matches!(spread_elem.as_ref(), CalcitTypeAnnotation::Never) {
          args.push(spread_elem.clone());
        }
        args
      }
    }
    _ => {
      ctx.type_err(
        errors,
        format!(
          "{label} spread tail must be `List<T>` or `Tuple`, got `{}`",
          spread_ty.to_brief_string()
        ),
      );
      return None;
    }
  };
  check_fn_signature_call(ctx, &fn_sig, None, false, &synth_args, expected_ret_hint, label, errors)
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
    return None;
  }
  let is_method = callee_def == "&method-spread";
  let Some(target_name) = raw_args.and_then(|a| a.first()).and_then(|e| match &e.kind {
    TypedExprKind::Literal(TypedLiteral::Str(s)) => Some(s.as_ref()),
    _ => None,
  }) else {
    ctx.type_err(
      errors,
      format!(
        "{label} target must be a string literal {} name",
        if is_method { "method" } else { "proc" }
      ),
    );
    return None;
  };
  let proc = if is_method {
    None
  } else if let Ok(p) = target_name.parse::<CalcitProc>() {
    Some(p)
  } else {
    ctx.type_err(errors, format!("`&apply-proc` targets unknown proc `{target_name}`"));
    return None;
  };
  if has_never(fixed_args) || (is_method && matches!(expanded_spread.as_ref(), CalcitTypeAnnotation::Never)) {
    return Some(Arc::new(CalcitTypeAnnotation::Never));
  }

  let (all_args, unpacked_raw, is_tuple) = match expanded_spread.as_ref() {
    CalcitTypeAnnotation::Tuple(slots) => {
      let all: Vec<_> = fixed_args.iter().chain(slots.iter()).cloned().collect();
      if has_never(&all) {
        return Some(Arc::new(CalcitTypeAnnotation::Never));
      }
      let raw = raw_args.and_then(|ra| {
        let TypedExprKind::TupleLiteral { elements } = &ra.last()?.kind else {
          return None;
        };
        (elements.len() == slots.len() && ra.len() >= 2)
          .then(|| ra[1..ra.len() - 1].iter().chain(elements.iter()).cloned().collect::<Vec<_>>())
      });
      (all, raw, true)
    }
    CalcitTypeAnnotation::List(spread_elem) => {
      if is_method && fixed_args.is_empty() {
        if matches!(spread_elem.as_ref(), CalcitTypeAnnotation::Never) {
          ctx.arity_err(errors, format!("{label} requires a receiver argument"));
          return None;
        }
        return Some(expected_ret_hint.clone());
      }
      (spread_list_args(fixed_args, spread_elem), None, false)
    }
    _ => return Some(expected_ret_hint.clone()),
  };

  let synth_opt = if is_method {
    let Some((recv, m_args)) = all_args.split_first() else {
      ctx.arity_err(errors, format!("{label} requires a receiver argument"));
      return None;
    };
    if !is_tuple && contains_dynamic_type(recv) {
      ctx.dyn_err(errors, format!("{label} receiver `{}` contains `Dynamic`", recv.to_brief_string()));
      return None;
    }
    Some((verify_method_call(ctx, recv, target_name, m_args, expected_ret_hint, errors)?, true))
  } else {
    let proc = proc.expect("proc checked");
    if is_tuple {
      if proc == CalcitProc::List
        && matches!(
          ctx.env.unfold_type_alias(expected_ret_hint, ctx.ns).as_ref(),
          CalcitTypeAnnotation::Tuple(_)
        )
      {
        Some((Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(all_args))), false))
      } else {
        let call = CallLintArgs {
          raw_args: unpacked_raw.as_deref(),
          arg_tys: &all_args,
          scope,
        };
        Some((verify_proc_call(ctx, proc, call, expected_ret_hint, label, errors)?, true))
      }
    } else {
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
      if matches!(proc, CalcitProc::List | CalcitProc::Set) {
        let elem = join_homogeneous_elements(ctx, label, &all_args, errors)?;
        let coll = Arc::new(if proc == CalcitProc::List {
          CalcitTypeAnnotation::List(elem)
        } else {
          CalcitTypeAnnotation::Set(elem)
        });
        Some((coll, false))
      } else if let Some(core_schema) = CORE_STDLIB_INDEX.schemas.get(&(Arc::from(CORE_NS), Arc::from(proc.as_ref())))
        && core_schema.resolve_to_fn().is_some()
        && !contains_dynamic_type(core_schema)
      {
        let spread_call: Vec<_> = std::iter::once(core_schema.clone())
          .chain(fixed_args.iter().cloned())
          .chain(std::iter::once(spread_ty.clone()))
          .collect();
        Some((
          verify_call_spread_direct_call(ctx, &spread_call, expected_ret_hint, label, errors)?,
          true,
        ))
      } else if let Some(proc_sig) = proc.get_type_signature() {
        check_proc_type_signature_args(ctx, &proc_sig.arg_types, &all_args, true, label, errors);
        (!contains_dynamic_type(&proc_sig.return_type) && !proc_sig.return_type.contains_type_var())
          .then(|| (proc_sig.return_type.clone(), false))
      } else {
        None
      }
    }
  };

  match synth_opt {
    Some((synth_ret, allow_fallback)) => check_spread_return_type(ctx, synth_ret, expected_ret_hint, label, allow_fallback, errors),
    None => Some(expected_ret_hint.clone()),
  }
}
