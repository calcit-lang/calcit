//! Direct call, `try`/`catch`, spread call, and data-shape intrinsic verification.

use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;

use crate::calcit::{CORE_NS, CalcitProc, CalcitTypeAnnotation as Ty, FnOpenReason};
use crate::typed_ir::{TypedDefKind, TypedExpr, TypedExprKind as Kind, TypedFn, TypedLiteral};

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
  let Kind::CallProc { proc, args } = &func.body[0].kind else {
    return None;
  };
  if args.len() != func.params.len()
    || !args
      .iter()
      .zip(&func.params)
      .all(|(a, p)| matches!(&a.kind, Kind::Local { sym, idx } if *sym == p.sym && *idx == p.idx))
  {
    return None;
  }
  let arity = proc.arity()?;
  (arity.min < func.params.len() && arity.max.is_none_or(|m| m >= func.params.len())).then_some(crate::calcit::ProcArity {
    min: arity.min,
    max: Some(func.params.len()),
  })
}

fn def_fn_type(env: &CoreLintEnv<'_>, def: &crate::typed_ir::TypedDef, ns: &str, f: &TypedFn) -> Arc<Ty> {
  if env.resolve_to_fn(&def.schema, ns).is_some() {
    def.schema.clone()
  } else {
    fn_type_from_typed_fn(f)
  }
}

pub(super) fn lookup_global_value_type(env: &CoreLintEnv<'_>, ns: &str, def_name: &str) -> Option<Arc<Ty>> {
  let key = (Arc::from(ns), Arc::from(def_name));
  let found = if let Some(def) = env.defs.get(&key) {
    match &def.kind {
      TypedDefKind::Function(f) => def_fn_type(env, def, ns, f),
      TypedDefKind::GlobalRef { value_ty, .. } => Arc::new(Ty::Ref(value_ty.clone(), Default::default())),
      TypedDefKind::StructDef(s) => Arc::new(Ty::StructDef(s.clone())),
      TypedDefKind::EnumDef(e) => Arc::new(Ty::EnumDef(e.clone())),
      TypedDefKind::TraitDef(t) => Arc::new(Ty::trait_bound(t.clone())),
      TypedDefKind::ImplDef(_) => def.schema.clone(),
      TypedDefKind::Const(expr) => {
        if let Some(t) = env.traits.get(&format!("{ns}/{def_name}")) {
          Arc::new(Ty::trait_bound(t.clone()))
        } else if !contains_dynamic_type(&expr.ty)
          && (matches!(def.schema.as_ref(), Ty::Dynamic) || env.is_subtype(&expr.ty, &def.schema, ns))
        {
          expr.ty.clone()
        } else if !matches!(def.schema.as_ref(), Ty::Dynamic) {
          def.schema.clone()
        } else {
          expr.ty.clone()
        }
      }
    }
  } else {
    let full = format!("{ns}/{def_name}");
    CORE_STDLIB_INDEX
      .structs
      .get(&full)
      .map(|s| Arc::new(Ty::StructDef(s.clone())))
      .or_else(|| CORE_STDLIB_INDEX.enums.get(&full).map(|e| Arc::new(Ty::EnumDef(e.clone()))))
      .or_else(|| CORE_STDLIB_INDEX.traits.get(&full).map(|t| Arc::new(Ty::trait_bound(t.clone()))))
      .or_else(|| CORE_STDLIB_INDEX.schemas.get(&key).cloned())
      .or_else(|| {
        (ns != CORE_NS && ns != "calcit.internal")
          .then(|| env.external_schemas.get(&key).cloned())
          .flatten()
      })?
  };
  if ns == CORE_NS
    && let Ty::Fn(sig) = found.as_ref()
    && sig.runtime_arity.is_none()
    && let Some(Ty::Fn(cs)) = CORE_STDLIB_INDEX.schemas.get(&key).map(Arc::as_ref)
    && cs.runtime_arity.is_some()
    && cs.arg_types.len() == sig.arg_types.len()
  {
    let mut s = sig.as_ref().clone();
    s.runtime_arity = cs.runtime_arity;
    return Some(Arc::new(Ty::Fn(Arc::new(s))));
  }
  Some(found)
}

fn has_never(tys: &[Arc<Ty>]) -> bool {
  tys.iter().any(|t| matches!(t.as_ref(), Ty::Never))
}

fn spread_list_args(fixed: &[Arc<Ty>], elem: &Arc<Ty>) -> Vec<Arc<Ty>> {
  let mut out = fixed.to_vec();
  if !matches!(elem.as_ref(), Ty::Never) {
    out.push(elem.clone());
  }
  out
}

#[derive(Clone, Copy)]
pub(super) struct CallLintArgs<'a> {
  pub(super) raw_args: Option<&'a [TypedExpr]>,
  pub(super) arg_tys: &'a [Arc<Ty>],
  pub(super) scope: &'a HashMap<(Arc<str>, u16), Arc<Ty>>,
}

impl<'a> CallLintArgs<'a> {
  pub(super) fn new(raw_args: Option<&'a [TypedExpr]>, arg_tys: &'a [Arc<Ty>], scope: &'a HashMap<(Arc<str>, u16), Arc<Ty>>) -> Self {
    Self { raw_args, arg_tys, scope }
  }
}

pub(super) fn verify_direct_call(
  ctx: &FnVerifyCtx<'_, '_>,
  callee_ns: &str,
  callee_def: &str,
  call_args: CallLintArgs<'_>,
  expected_ret_hint: &Arc<Ty>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<Ty>> {
  let CallLintArgs { raw_args, arg_tys, .. } = call_args;
  let unfold = |t: &Arc<Ty>| ctx.env.unfold_type_alias(t, ctx.ns);
  if callee_ns == CORE_NS {
    match callee_def {
      "println" | "echo" | "eprintln" => return Some(Arc::new(Ty::Unit)),
      "&call-spread" => {
        if let Some(Kind::ListLiteral { elements, .. }) = raw_args.and_then(|rs| rs.last()).map(|e| &e.kind)
          && !arg_tys.is_empty()
        {
          let mut exact = arg_tys.to_vec();
          *exact.last_mut().expect("non-empty") = Arc::new(Ty::Tuple(Arc::new(elements.iter().map(|e| e.ty.clone()).collect())));
          return verify_call_spread_direct_call(ctx, &exact, expected_ret_hint, label, errors);
        }
        return verify_call_spread_direct_call(ctx, arg_tys, expected_ret_hint, label, errors);
      }
      "&assert-numeric" => {
        if !ctx.check_arity(errors, label, arg_tys.len(), 1, Some(1)) {
          return None;
        }
        if !matches!(unfold(expected_ret_hint).as_ref(), Ty::Numeric(_)) {
          ctx.expect_type(errors, label, expected_ret_hint, "refined `Numeric`");
          return None;
        }
        if !matches!(unfold(&arg_tys[0]).as_ref(), Ty::Number | Ty::Numeric(_) | Ty::Never) {
          ctx.expect_type(errors, label, &arg_tys[0], "`Number` or `Numeric`");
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
        if callee_def.contains("parse-cirru-edn") {
          ctx.check_subtype_desc(errors, &arg_tys[0], &Ty::String, &format!("`{callee_def}` input"));
        }
        ctx.check_subtype_desc(errors, &arg_tys[1], &Ty::String, &format!("`{callee_def}` shape descriptor"));
        return (ctx.allow_decode_dyn || !contains_dynamic_type(expected_ret_hint)).then(|| expected_ret_hint.clone());
      }
      "update" if arg_tys.len() == 3 => {
        let Some(cb) = ctx.env.resolve_to_fn(&arg_tys[2], ctx.ns) else {
          ctx.expect_type(errors, "`update`", &arg_tys[2], "unary callback `Fn`");
          return None;
        };
        let ar = cb.call_arity();
        return (ctx.check_arity(errors, "`update` callback", 1, ar.min, ar.max)
          && (ctx.allow_decode_dyn || !contains_dynamic_type(expected_ret_hint)))
        .then(|| expected_ret_hint.clone());
      }
      "includes?" if arg_tys.len() == 2 && matches!(unfold(&arg_tys[0]).as_ref(), Ty::Tuple(_)) => {
        let (a, b) = (arg_tys[0].to_brief_string(), arg_tys[1].to_brief_string());
        if !ctx.allow_decode_dyn && (contains_dynamic_type(&arg_tys[0]) || contains_dynamic_type(&arg_tys[1])) {
          ctx.dyn_err(errors, format!("`includes?` compares unsealed dynamic operands `{a}` and `{b}`"));
        }
        return Some(Arc::new(Ty::Bool));
      }
      _ => {}
    }
  }

  let key = (Arc::from(callee_ns), Arc::from(callee_def));
  let is_core = callee_ns == CORE_NS || callee_ns == "calcit.internal";
  if !ctx.env.defs.contains_key(&key)
    && is_core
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
      ctx.expect_type(errors, &format!("{label} callee `{callee_ns}/{callee_def}`"), &fn_ty, "`Fn` schema");
      return None;
    };
    (sig, false)
  } else if let Some(cs) = CORE_STDLIB_INDEX.schemas.get(&key) {
    let Some(sig) = ctx.env.resolve_to_fn(cs, CORE_NS) else {
      ctx.expect_type(errors, &format!("{label} stdlib `{callee_ns}/{callee_def}`"), cs, "callable `Fn`");
      return None;
    };
    (sig, true)
  } else if !is_core
    && let Some(ext) = ctx.env.external_schemas.get(&key)
    && let Some(sig) = ctx.env.resolve_to_fn(ext, callee_ns)
    && (!contains_dynamic_type(ext)
      || (ctx.js_target_mode && sig.open_reason.0 == Some(FnOpenReason::Decode) && !contains_dynamic_type(&sig.return_type)))
  {
    (sig, false)
  } else {
    ctx.err(
      errors,
      CoreLintErrorKind::UnresolvedGlobal,
      format!("unresolved direct call target `{callee_ns}/{callee_def}`"),
    );
    return None;
  };

  let ret = check_fn_signature_call(ctx, &fn_sig, None, is_stdlib, arg_tys, expected_ret_hint, label, errors)?;
  if is_stdlib
    && callee_ns == CORE_NS
    && let Ty::List(elem_ty) = unfold(&ret).as_ref()
  {
    let homo_len = |ty: &Arc<Ty>| match unfold(ty).as_ref() {
      Ty::Tuple(slots) if Ty::homogeneous_tuple_item(slots).is_some() => Some(slots.len()),
      _ => None,
    };
    let out_len = match callee_def {
      "map" | "&list:map" | "map-indexed" if arg_tys.len() == 2 => homo_len(&arg_tys[0]),
      "zip-with" if arg_tys.len() == 3 => homo_len(&arg_tys[0]).zip(homo_len(&arg_tys[1])).map(|(a, b)| a.min(b)),
      _ => None,
    };
    if let Some(len) = out_len {
      return Some(Arc::new(Ty::Tuple(Arc::new(vec![elem_ty.clone(); len]))));
    }
  }
  Some(ret)
}

fn verify_try_catch_direct_call(
  ctx: &FnVerifyCtx<'_, '_>,
  arg_tys: &[Arc<Ty>],
  expected_ret_hint: &Arc<Ty>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<Ty>> {
  if !ctx.check_arity(errors, label, arg_tys.len(), 2, Some(2)) || contains_dynamic_type(expected_ret_hint) {
    return None;
  }
  let Some(thunk) = arg_tys[0].resolve_to_fn() else {
    ctx.expect_type(errors, &format!("{label} body thunk"), &arg_tys[0], "`Fn`");
    return None;
  };
  if !thunk.arg_types.is_empty() {
    ctx.arity_err(
      errors,
      format!("{label} body thunk must take 0 arguments, got {}", thunk.arg_types.len()),
    );
    return None;
  }
  if matches!(ctx.env.unfold_type_alias(&arg_tys[1], ctx.ns).as_ref(), Ty::Never) {
    return Some(thunk.return_type.clone());
  }
  let Some(handler) = arg_tys[1].resolve_to_fn() else {
    ctx.expect_type(errors, &format!("{label} handler"), &arg_tys[1], "`Fn`");
    return None;
  };
  let h_ret = check_fn_signature_call(
    ctx,
    &handler,
    None,
    false,
    &[Arc::new(Ty::String)],
    expected_ret_hint,
    &format!("{label} handler"),
    errors,
  )?;
  let b_ret = &thunk.return_type;
  if let Some(joined) = ctx.env.join_types(b_ret, &h_ret, ctx.ns)
    && !contains_dynamic_type(&joined)
  {
    return Some(joined);
  }
  if !contains_dynamic_type(b_ret)
    && !contains_dynamic_type(&h_ret)
    && ctx.env.is_subtype(b_ret, expected_ret_hint, ctx.ns)
    && ctx.env.is_subtype(&h_ret, expected_ret_hint, ctx.ns)
  {
    return Some(expected_ret_hint.clone());
  }
  let (bb, hb) = (b_ret.to_brief_string(), h_ret.to_brief_string());
  ctx.type_err(
    errors,
    format!("incompatible `try` body (`{bb}`) and handler (`{hb}`) return types"),
  );
  None
}

pub(super) fn verify_call_spread_direct_call(
  ctx: &FnVerifyCtx<'_, '_>,
  arg_tys: &[Arc<Ty>],
  expected_ret_hint: &Arc<Ty>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<Ty>> {
  if !ctx.check_arity(errors, label, arg_tys.len(), 2, None) {
    return None;
  }
  let (callee_ty, fixed, spread_ty) = (&arg_tys[0], &arg_tys[1..arg_tys.len() - 1], &arg_tys[arg_tys.len() - 1]);
  let (u_callee, u_spread) = (
    ctx.env.unfold_type_alias(callee_ty, ctx.ns),
    ctx.env.unfold_type_alias(spread_ty, ctx.ns),
  );
  if ctx.allow_decode_dyn && (matches!(u_callee.as_ref(), Ty::Dynamic) || u_callee.is_any_fn_family()) {
    if has_never(fixed) || matches!(u_spread.as_ref(), Ty::Never) {
      return Some(Arc::new(Ty::Never));
    }
    if matches!(u_spread.as_ref(), Ty::List(_) | Ty::Tuple(_) | Ty::Dynamic) {
      return Some(Arc::new(Ty::Dynamic));
    }
    ctx.expect_type(errors, &format!("{label} spread tail"), spread_ty, "`List<T>` or `Tuple`");
    return None;
  }
  let Some(fn_sig) = ctx.env.resolve_to_fn(callee_ty, ctx.ns) else {
    ctx.expect_type(errors, &format!("{label} target"), callee_ty, "closed `Fn` type");
    return None;
  };
  let synth_args = match u_spread.as_ref() {
    Ty::Tuple(slots) => fixed.iter().chain(slots.iter()).cloned().collect::<Vec<_>>(),
    Ty::List(elem) if !fn_sig.cases.is_empty() => {
      if !fn_sig
        .cases
        .iter()
        .any(|c| c.rest_type.is_some() || fixed.len() <= c.arg_types.len())
      {
        ctx.arity_err(
          errors,
          format!(
            "{label} passes {} fixed argument(s), exceeding all {} overload case(s)",
            fixed.len(),
            fn_sig.cases.len()
          ),
        );
        return None;
      }
      spread_list_args(fixed, elem)
    }
    Ty::List(elem) => {
      if fn_sig.rest_type.is_none() && fixed.len() > fn_sig.arg_types.len() {
        let (fl, al) = (fixed.len(), fn_sig.arg_types.len());
        ctx.arity_err(
          errors,
          format!("{label} passes {fl} fixed argument(s) to function expecting at most {al}"),
        );
        return None;
      }
      let mut args = fixed.to_vec();
      args.extend(std::iter::repeat_n(
        elem.clone(),
        fn_sig.arg_types.len().saturating_sub(fixed.len()),
      ));
      if fn_sig.rest_type.is_some() && !matches!(elem.as_ref(), Ty::Never) {
        args.push(elem.clone());
      }
      args
    }
    _ => {
      ctx.expect_type(errors, &format!("{label} spread tail"), spread_ty, "`List<T>` or `Tuple`");
      return None;
    }
  };
  check_fn_signature_call(ctx, &fn_sig, None, false, &synth_args, expected_ret_hint, label, errors)
}

fn verify_spread_intrinsic_direct_call(
  ctx: &FnVerifyCtx<'_, '_>,
  callee_def: &str,
  call_args: CallLintArgs<'_>,
  expected_ret_hint: &Arc<Ty>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<Ty>> {
  let CallLintArgs { raw_args, arg_tys, scope } = call_args;
  if !ctx.check_arity(errors, label, arg_tys.len(), 2, None)
    || !ctx.check_subtype(errors, &arg_tys[0], &Ty::String, || {
      format!(
        "{label} target name must synthesize `String`, got `{}`",
        arg_tys[0].to_brief_string()
      )
    })
  {
    return None;
  }
  let (fixed, spread_ty) = (&arg_tys[1..arg_tys.len() - 1], &arg_tys[arg_tys.len() - 1]);
  let u_spread = ctx.env.unfold_type_alias(spread_ty, ctx.ns);
  if !matches!(u_spread.as_ref(), Ty::List(_) | Ty::Tuple(_) | Ty::Never) {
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
  let Some(target) = raw_args.and_then(|a| a.first()).and_then(|e| match &e.kind {
    Kind::Literal(TypedLiteral::Str(s)) => Some(s.as_ref()),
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
  } else if let Ok(p) = target.parse::<CalcitProc>() {
    Some(p)
  } else {
    ctx.type_err(errors, format!("`&apply-proc` targets unknown proc `{target}`"));
    return None;
  };
  if has_never(fixed) || (is_method && matches!(u_spread.as_ref(), Ty::Never)) {
    return Some(Arc::new(Ty::Never));
  }

  let (all_args, unpacked_raw, is_tuple) = match u_spread.as_ref() {
    Ty::Tuple(slots) => {
      let all: Vec<_> = fixed.iter().chain(slots.iter()).cloned().collect();
      if has_never(&all) {
        return Some(Arc::new(Ty::Never));
      }
      let raw = raw_args.and_then(|ra| {
        let Kind::TupleLiteral { elements } = &ra.last()?.kind else {
          return None;
        };
        (elements.len() == slots.len() && ra.len() >= 2)
          .then(|| ra[1..ra.len() - 1].iter().chain(elements.iter()).cloned().collect::<Vec<_>>())
      });
      (all, raw, true)
    }
    Ty::List(elem) => {
      if is_method && fixed.is_empty() {
        if matches!(elem.as_ref(), Ty::Never) {
          ctx.arity_err(errors, format!("{label} requires a receiver argument"));
          return None;
        }
        return Some(expected_ret_hint.clone());
      }
      (spread_list_args(fixed, elem), None, false)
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
    Some((verify_method_call(ctx, recv, target, m_args, expected_ret_hint, errors)?, true))
  } else {
    let proc = proc.expect("proc checked");
    if is_tuple {
      if proc == CalcitProc::List && matches!(ctx.env.unfold_type_alias(expected_ret_hint, ctx.ns).as_ref(), Ty::Tuple(_)) {
        Some((Arc::new(Ty::Tuple(Arc::new(all_args))), false))
      } else {
        let call = CallLintArgs::new(unpacked_raw.as_deref(), &all_args, scope);
        Some((verify_proc_call(ctx, proc, call, expected_ret_hint, label, errors)?, true))
      }
    } else {
      if let Some(max) = proc.arity().and_then(|a| a.max)
        && fixed.len() > max
      {
        ctx.arity_err(
          errors,
          format!(
            "{label} passes {} fixed argument(s) to `{target}` expecting at most {max}",
            fixed.len()
          ),
        );
        return None;
      }
      if matches!(proc, CalcitProc::List | CalcitProc::Set) {
        let elem = join_homogeneous_elements(ctx, label, &all_args, errors)?;
        Some((
          Arc::new(if proc == CalcitProc::List { Ty::List(elem) } else { Ty::Set(elem) }),
          false,
        ))
      } else if let Some(cs) = CORE_STDLIB_INDEX.schemas.get(&(Arc::from(CORE_NS), Arc::from(proc.as_ref())))
        && cs.resolve_to_fn().is_some()
        && !contains_dynamic_type(cs)
      {
        let spread_call: Vec<_> = std::iter::once(cs.clone())
          .chain(fixed.iter().cloned())
          .chain(std::iter::once(spread_ty.clone()))
          .collect();
        Some((
          verify_call_spread_direct_call(ctx, &spread_call, expected_ret_hint, label, errors)?,
          true,
        ))
      } else if let Some(sig) = proc.get_type_signature() {
        check_proc_type_signature_args(ctx, &sig.arg_types, &all_args, true, label, errors);
        (!contains_dynamic_type(&sig.return_type) && !sig.return_type.contains_type_var()).then(|| (sig.return_type.clone(), false))
      } else {
        None
      }
    }
  };

  match synth_opt {
    Some((ret, true)) if contains_dynamic_type(&ret) || ret.contains_type_var() => Some(expected_ret_hint.clone()),
    Some((ret, _)) => ctx.check_subtype_desc(errors, &ret, expected_ret_hint, label).then_some(ret),
    None => Some(expected_ret_hint.clone()),
  }
}
