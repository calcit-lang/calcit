//! Builtin `CalcitProc` call verification.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::calcit::{CORE_NS, CalcitProc, CalcitTypeAnnotation};
use crate::typed_ir::{TypedDefKind, TypedExpr, TypedExprKind, TypedLiteral, TypedMatchPattern};

use super::calls::CallLintArgs;
use super::defs::{FnVerifyCtx, LocalScope};
use super::env::CoreLintEnv;
use super::generics::{
  bind_generic_vars, build_type_var_subst, extract_non_negative_int_literal, instantiate_poly_fn_against, mentions_any_type_var,
  subst_opt,
};
use super::methods::{check_fn_signature_call, join_homogeneous_elements, unsolved_generic_names};
use super::stdlib::CORE_STDLIB_INDEX;
use super::subtype::{contains_dynamic_type, core_option_type, simple_fn_sig};
use super::{CoreLintError, CoreLintErrorKind};

fn enum_slot_types(
  enum_def: &crate::calcit::CalcitEnumDef,
  type_args: &[Arc<CalcitTypeAnnotation>],
  slot: usize,
) -> Vec<Arc<CalcitTypeAnnotation>> {
  let subst = build_type_var_subst(enum_def.generics(), type_args);
  enum_def
    .variants()
    .iter()
    .filter_map(|v| v.payload_types().get(slot).map(|pt| subst_opt(pt, &subst)))
    .collect()
}

pub(super) fn check_proc_type_signature_args(
  ctx: &FnVerifyCtx<'_, '_>,
  expected_args: &[Arc<CalcitTypeAnnotation>],
  arg_tys: &[Arc<CalcitTypeAnnotation>],
  allow_variadic_tail: bool,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) {
  for (idx, actual_arg) in arg_tys.iter().enumerate() {
    let expected_arg = expected_args.get(idx).or_else(|| {
      allow_variadic_tail
        .then(|| {
          expected_args
            .last()
            .filter(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Variadic(_)))
        })
        .flatten()
    });
    if let Some(expected_arg) = expected_arg {
      let target = match expected_arg.as_ref() {
        CalcitTypeAnnotation::Variadic(inner) => inner.as_ref(),
        other => other,
      };
      if !contains_dynamic_type(target) && !target.contains_type_var() {
        ctx.check_subtype_desc(errors, actual_arg, target, &format!("{label} argument #{idx}"));
      }
    }
  }
}

fn visit_shortcut_tails<F>(expr: &TypedExpr, subst: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>, scope: &LocalScope, on_leaf: &mut F)
where
  F: FnMut(&TypedExpr, &LocalScope),
{
  if matches!(subst_opt(&expr.ty, subst).as_ref(), CalcitTypeAnnotation::Never) {
    return;
  }
  match &expr.kind {
    TypedExprKind::Do(items) => {
      if let Some(tail) = items.last() {
        visit_shortcut_tails(tail, subst, scope, on_leaf);
      }
    }
    TypedExprKind::Let { binding, init, body } => {
      let Some(tail) = body.last() else { return };
      let mut inner = scope.clone();
      let (bt, it) = (subst_opt(&binding.ty, subst), subst_opt(&init.ty, subst));
      inner.insert(
        (binding.sym.clone(), binding.idx),
        if contains_dynamic_type(&bt) && !contains_dynamic_type(&it) {
          it
        } else {
          bt
        },
      );
      visit_shortcut_tails(tail, subst, &inner, on_leaf);
    }
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => {
      visit_shortcut_tails(then_branch, subst, scope, on_leaf);
      visit_shortcut_tails(else_branch, subst, scope, on_leaf);
    }
    TypedExprKind::Match { arms, .. } => {
      for arm in arms {
        let mut arm_scope = scope.clone();
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            arm_scope.insert((b.sym.clone(), b.idx), subst_opt(&b.ty, subst));
          }
        }
        visit_shortcut_tails(&arm.body, subst, &arm_scope, on_leaf);
      }
    }
    _ => on_leaf(expr, scope),
  }
}

fn verify_foldl_shortcut_proc(
  ctx: &FnVerifyCtx<'_, '_>,
  raw_args: Option<&[TypedExpr]>,
  arg_tys: &[Arc<CalcitTypeAnnotation>],
  scope: &LocalScope,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if !ctx.check_arity(errors, label, arg_tys.len(), 4, Some(4)) {
    return None;
  }
  if !ctx.allow_decode_dyn && arg_tys.iter().any(|t| contains_dynamic_type(t)) {
    ctx.dyn_err(errors, format!("{label} carries unsealed `Dynamic` operand"));
    return None;
  }
  let elem_ty = match ctx.env.unfold_type_alias(&arg_tys[0], ctx.ns).as_ref() {
    CalcitTypeAnnotation::List(elem) | CalcitTypeAnnotation::Set(elem) => elem.clone(),
    CalcitTypeAnnotation::Map(k, v) => Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![k.clone(), v.clone()]))),
    CalcitTypeAnnotation::Tuple(slots) => join_homogeneous_elements(ctx, label, slots, errors)?,
    CalcitTypeAnnotation::Never => Arc::new(CalcitTypeAnnotation::Never),
    _ => {
      ctx.type_err(
        errors,
        format!(
          "{label} collection argument must be a compatible collection, got `{}`",
          arg_tys[0].to_brief_string()
        ),
      );
      return None;
    }
  };
  let (init_ty, default_ty) = (&arg_tys[1], &arg_tys[2]);
  let Some(cb_sig) = ctx.env.resolve_to_fn(&arg_tys[3], ctx.ns) else {
    ctx.type_err(
      errors,
      format!("{label} reducer must have `Fn` type, got `{}`", arg_tys[3].to_brief_string()),
    );
    return None;
  };
  if cb_sig.rest_type.is_some() || cb_sig.arg_types.len() != 2 {
    ctx.arity_err(
      errors,
      format!(
        "{label} reducer must accept exactly 2 arguments (accumulator, element), got `{}`",
        arg_tys[3].to_brief_string()
      ),
    );
    return None;
  }

  let resolved_reducer = raw_args.and_then(|rs| rs.get(3)).and_then(|e| match &e.kind {
    TypedExprKind::Lambda(f) => (!f.is_async && f.rest_param.is_none() && f.params.len() == 2)
      .then(|| (f, ctx.ns.to_owned(), cb_sig.generics.as_ref().clone(), scope.clone())),
    TypedExprKind::GlobalRef { ns, def, .. } => {
      let d = ctx.env.defs.get(&(ns.clone(), def.clone())).copied()?;
      let TypedDefKind::Function(f) = &d.kind else { return None };
      let g = ctx
        .env
        .resolve_to_fn(&d.schema, ns.as_ref())
        .map(|s| s.generics.as_ref().clone())
        .unwrap_or_default();
      (!f.is_async && f.rest_param.is_none() && f.params.len() == 2).then(|| (f, ns.to_string(), g, LocalScope::new()))
    }
    _ => None,
  });

  let analyze = |extra_acc: Option<&Arc<CalcitTypeAnnotation>>| {
    let (func, callee_ns, poly_generics, mut fn_scope) = resolved_reducer.clone()?;
    let tail = func.body.last()?;
    let mut subst = HashMap::new();
    if !poly_generics.is_empty() {
      for acc in extra_acc.into_iter().chain(std::iter::once(init_ty)) {
        let _ = bind_generic_vars(ctx.env, &func.params[0].ty, acc, &poly_generics, &mut subst, &callee_ns);
      }
      let _ = bind_generic_vars(ctx.env, &func.params[1].ty, &elem_ty, &poly_generics, &mut subst, &callee_ns);
    }
    for p in &func.params {
      fn_scope.insert((p.sym.clone(), p.idx), subst_opt(&p.ty, &subst));
    }
    let unresolved = unsolved_generic_names(&poly_generics, &subst);
    let (mut conts, mut shorts, mut valid) = (Vec::new(), Vec::new(), true);
    let resolve = |e: &TypedExpr, sc: &LocalScope| match &e.kind {
      TypedExprKind::Local { sym, idx } => sc.get(&(sym.clone(), *idx)).cloned().unwrap_or_else(|| subst_opt(&e.ty, &subst)),
      _ => subst_opt(&e.ty, &subst),
    };
    visit_shortcut_tails(tail, &subst, &fn_scope, &mut |leaf, sc| {
      let TypedExprKind::CallProc {
        proc: CalcitProc::NativeEnum,
        args,
      } = &leaf.kind
      else {
        valid = false;
        return;
      };
      if args.len() != 2 {
        valid = false;
        return;
      }
      let (ctrl, pay) = (resolve(&args[0], sc), resolve(&args[1], sc));
      if contains_dynamic_type(&pay) || !ctx.env.is_subtype(&ctrl, &CalcitTypeAnnotation::Bool, &callee_ns) {
        valid = false;
        return;
      }
      if !matches!(pay.as_ref(), CalcitTypeAnnotation::Never) && !mentions_any_type_var(&pay, &unresolved) {
        match &args[0].kind {
          TypedExprKind::Literal(TypedLiteral::Bool(false)) => conts.push(pay),
          TypedExprKind::Literal(TypedLiteral::Bool(true)) => shorts.push(pay),
          _ => {
            conts.push(pay.clone());
            shorts.push(pay);
          }
        }
      }
    });
    Some((conts, shorts, valid, callee_ns))
  };

  let join_with = |base: &Arc<CalcitTypeAnnotation>, extra: &[Arc<CalcitTypeAnnotation>]| {
    let cands: Vec<_> = std::iter::once(base.clone()).chain(extra.iter().cloned()).collect();
    join_homogeneous_elements(ctx, label, &cands, &mut Vec::new()).unwrap_or_else(|| base.clone())
  };
  let first = analyze(None);
  let acc_hint = first.as_ref().map_or_else(|| init_ty.clone(), |(c, _, _, _)| join_with(init_ty, c));
  let eff_cb = if cb_sig.generics.is_empty() {
    cb_sig.as_ref().clone()
  } else {
    let expected = simple_fn_sig(
      vec![],
      vec![acc_hint.clone(), elem_ty.clone()],
      None,
      Arc::new(CalcitTypeAnnotation::enum_type(crate::calcit::internal_anonymous_enum_def())),
      HashSet::new(),
    );
    let Some(inst) = instantiate_poly_fn_against(ctx, &cb_sig, &expected, &HashSet::new(), 3, true) else {
      ctx.type_err(
        errors,
        format!(
          "{label} polymorphic reducer `{}` failed constraints for `({}, {})`",
          arg_tys[3].to_brief_string(),
          acc_hint.to_brief_string(),
          elem_ty.to_brief_string()
        ),
      );
      return None;
    };
    inst
  };
  let final_pass = if cb_sig.generics.is_empty() {
    first
  } else {
    analyze(Some(&eff_cb.arg_types[0]))
  };
  let res_ty = join_with(default_ty, final_pass.as_ref().map_or(&[][..], |(_, s, _, _)| s.as_slice()));
  for (idx, (actual, role)) in [(init_ty, "initializer"), (&elem_ty, "element")].into_iter().enumerate() {
    ctx.check_subtype(errors, actual, &eff_cb.arg_types[idx], || {
      format!(
        "{label} reducer parameter #{idx} expects `{}`, {role} synthesizes `{}`",
        eff_cb.arg_types[idx].to_brief_string(),
        actual.to_brief_string()
      )
    });
  }
  if !matches!(eff_cb.return_type.as_ref(), CalcitTypeAnnotation::Never)
    && !eff_cb.return_type.is_any_enum_family()
    && ctx.env.resolve_enum(&eff_cb.return_type, ctx.ns).is_none()
  {
    ctx.type_err(
      errors,
      format!(
        "{label} reducer must return an enum (`:: bool acc`), got `{}`",
        eff_cb.return_type.to_brief_string()
      ),
    );
  }
  let proven = !contains_dynamic_type(&res_ty)
    && !eff_cb.is_async_invocation()
    && (matches!(eff_cb.return_type.as_ref(), CalcitTypeAnnotation::Never)
      || final_pass.is_some_and(|(conts, shorts, valid, ns)| {
        valid
          && conts.iter().all(|t| ctx.env.is_subtype(t, &eff_cb.arg_types[0], &ns))
          && shorts.iter().all(|t| ctx.env.is_subtype(t, &res_ty, &ns))
      }));
  Some(if proven { res_ty } else { Arc::new(CalcitTypeAnnotation::Dynamic) })
}

fn is_valid_impl_head_type(env: &CoreLintEnv<'_>, ty: &Arc<CalcitTypeAnnotation>, ns: &str, depth: usize) -> bool {
  if depth > 32 {
    return false;
  }
  let u = env.unfold_type_alias(ty, ns);
  if let Some((uk, members)) = env.resolve_closed_union_members(&u, ns) {
    let decl_ns = uk.rsplit_once('/').map_or(ns, |(u_ns, _)| u_ns);
    return !members.is_empty() && members.iter().all(|m| is_valid_impl_head_type(env, m, decl_ns, depth + 1));
  }
  matches!(
    u.as_ref(),
    CalcitTypeAnnotation::TraitSet(_)
      | CalcitTypeAnnotation::TraitDef(_)
      | CalcitTypeAnnotation::OpenFamily(crate::calcit::OpenTypeFamily::TraitDef)
      | CalcitTypeAnnotation::Tag
      | CalcitTypeAnnotation::Symbol
      | CalcitTypeAnnotation::String
      | CalcitTypeAnnotation::Never
  )
}

fn verify_enum_slot_proc(
  ctx: &FnVerifyCtx<'_, '_>,
  is_assoc: bool,
  op: &str,
  raw_args: Option<&[TypedExpr]>,
  arg_tys: &[Arc<CalcitTypeAnnotation>],
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let arity = if is_assoc { 3 } else { 2 };
  if !ctx.check_arity(errors, &format!("`{op}`"), arg_tys.len(), arity, Some(arity)) {
    return None;
  }
  let (e_arg, idx_arg) = (&arg_tys[0], &arg_tys[1]);
  if !e_arg.is_any_enum_family() && ctx.env.resolve_enum(e_arg, ctx.ns).is_none() {
    ctx.type_err(errors, format!("`{op}` expects enum, got `{}`", e_arg.to_brief_string()));
    return None;
  }
  ctx.check_subtype_desc(errors, idx_arg, &CalcitTypeAnnotation::Number, &format!("`{op}` index"));
  let lit_idx = raw_args.and_then(|a| a.get(1)).and_then(extract_non_negative_int_literal);

  if lit_idx == Some(0) {
    if is_assoc {
      ctx.check_subtype_desc(errors, &arg_tys[2], &CalcitTypeAnnotation::Tag, &format!("`{op}` at index 0"));
      return Some(e_arg.clone());
    }
    if let Some(TypedExpr {
      kind: TypedExprKind::CallProc {
        proc: CalcitProc::NativeEnum,
        args: c_args,
      },
      ..
    }) = raw_args.and_then(|a| a.first())
      && let Some(head) = c_args.first()
    {
      return Some(head.ty.clone());
    }
    return Some(Arc::new(CalcitTypeAnnotation::Tag));
  }

  let resolved = ctx.env.resolve_enum(e_arg, ctx.ns);
  if let Some((ed, t_args)) = &resolved
    && let Some(k) = lit_idx
    && (!is_assoc || !CalcitTypeAnnotation::is_anonymous_enum_def(ed))
  {
    let slots = enum_slot_types(ed, t_args, k - 1);
    if slots.is_empty() {
      ctx.enum_err(errors, format!("`{op}` index {k} is out of range for enum `{}`", ed.name()));
      return None;
    }
    if !is_assoc {
      return join_homogeneous_elements(ctx, label, &slots, errors);
    }
    if !slots.iter().all(|st| ctx.env.is_subtype(&arg_tys[2], st, ctx.ns)) {
      ctx.type_err(
        errors,
        format!(
          "`{op}` payload `{}` is incompatible with slot #{} of `{}`",
          arg_tys[2].to_brief_string(),
          k - 1,
          ed.name()
        ),
      );
    }
    return Some(e_arg.clone());
  }

  if !is_assoc {
    if let Some((ed, t_args)) = &resolved
      && ed.variants().len() == 1
      && !ed.variants()[0].payload_types().is_empty()
    {
      let subst = build_type_var_subst(ed.generics(), t_args);
      let slots: Vec<_> = ed.variants()[0].payload_types().iter().map(|pt| subst_opt(pt, &subst)).collect();
      return join_homogeneous_elements(ctx, label, &slots, errors);
    }
    ctx.enum_err(
      errors,
      format!(
        "`{op}` on `{}` cannot statically synthesize a closed slot type without `match`",
        e_arg.to_brief_string()
      ),
    );
    return None;
  }

  if let Some((ed, t_args)) = &resolved
    && !CalcitTypeAnnotation::is_anonymous_enum_def(ed)
  {
    let subst = build_type_var_subst(ed.generics(), t_args);
    let all: Vec<_> = ed
      .variants()
      .iter()
      .flat_map(|v| v.payload_types().iter().map(|pt| subst_opt(pt, &subst)))
      .collect();
    if !all.is_empty()
      && !ctx.env.is_subtype(&arg_tys[2], &CalcitTypeAnnotation::Tag, ctx.ns)
      && !all.iter().all(|st| ctx.env.is_subtype(&arg_tys[2], st, ctx.ns))
    {
      ctx.type_err(
        errors,
        format!(
          "`{op}` payload `{}` is incompatible with variant payload slots of `{}`",
          arg_tys[2].to_brief_string(),
          ed.name()
        ),
      );
    }
  }
  Some(e_arg.clone())
}

pub(super) fn verify_proc_call(
  ctx: &FnVerifyCtx<'_, '_>,
  proc: CalcitProc,
  call_args: CallLintArgs<'_>,
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let CallLintArgs { raw_args, arg_tys, scope } = call_args;
  if let Some(arity) = proc.arity()
    && !ctx.check_arity(errors, label, arg_tys.len(), arity.min, arity.max)
  {
    return None;
  }

  let foldl_normalized: Vec<Arc<CalcitTypeAnnotation>>;
  let arg_tys: &[Arc<CalcitTypeAnnotation>] = if matches!(proc, CalcitProc::Foldl | CalcitProc::NativeListFoldl)
    && let Some(coll) = arg_tys.first()
    && let Some(elem) = match ctx.env.unfold_type_alias(coll, ctx.ns).as_ref() {
      CalcitTypeAnnotation::Map(k, v) => Some(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![k.clone(), v.clone()])))),
      CalcitTypeAnnotation::Set(item) => Some(item.clone()),
      _ => None,
    } {
    foldl_normalized = std::iter::once(Arc::new(CalcitTypeAnnotation::List(elem)))
      .chain(arg_tys[1..].iter().cloned())
      .collect();
    &foldl_normalized
  } else {
    arg_tys
  };

  match proc {
    CalcitProc::List | CalcitProc::Set => {
      let elem = join_homogeneous_elements(ctx, label, arg_tys, errors)?;
      return Some(Arc::new(if proc == CalcitProc::List {
        CalcitTypeAnnotation::List(elem)
      } else {
        CalcitTypeAnnotation::Set(elem)
      }));
    }
    CalcitProc::AtomDeref => {
      if let CalcitTypeAnnotation::Ref(inner, _) = ctx.env.unfold_type_alias(arg_tys.first()?, ctx.ns).as_ref() {
        return Some(inner.clone());
      }
      ctx.type_err(
        errors,
        format!("`deref` (`@`) expects `Ref<T>`, got `{}`", arg_tys[0].to_brief_string()),
      );
      return None;
    }
    CalcitProc::Ref => {
      let first = arg_tys.first()?;
      if let CalcitTypeAnnotation::Ref(exp, _) = ctx.env.unfold_type_alias(expected_ret_hint, ctx.ns).as_ref()
        && !contains_dynamic_type(exp)
        && ctx.env.is_subtype(first, exp, ctx.ns)
      {
        return Some(expected_ret_hint.clone());
      }
      return Some(Arc::new(CalcitTypeAnnotation::Ref(first.clone(), Default::default())));
    }
    CalcitProc::NativeListNth => {
      let (list_arg, idx_arg) = (arg_tys.first()?, arg_tys.get(1)?);
      ctx.check_subtype_desc(errors, idx_arg, &CalcitTypeAnnotation::Number, "`&list:nth` index");
      match ctx.env.unfold_type_alias(list_arg, ctx.ns).as_ref() {
        CalcitTypeAnnotation::List(elem) => return Some(elem.clone()),
        CalcitTypeAnnotation::Tuple(items) => {
          if let Some(TypedExprKind::Literal(TypedLiteral::Number(n))) = raw_args.and_then(|a| a.get(1)).map(|e| &e.kind) {
            if *n >= 0.0 && n.fract() == 0.0 {
              if let Some(slot) = items.get(*n as usize) {
                return Some(slot.clone());
              }
              ctx.type_err(
                errors,
                format!("`&list:nth` tuple index {n} out of bounds for tuple of length {}", items.len()),
              );
            } else {
              ctx.type_err(errors, format!("`&list:nth` tuple index `{n}` must be a non-negative integer"));
            }
            return None;
          }
          return join_homogeneous_elements(ctx, label, items, errors);
        }
        _ => {
          ctx.type_err(
            errors,
            format!("`&list:nth` expects `List<T>`, got `{}`", list_arg.to_brief_string()),
          );
          return None;
        }
      }
    }
    CalcitProc::NativeListCount
      if matches!(
        ctx.env.unfold_type_alias(arg_tys.first()?, ctx.ns).as_ref(),
        CalcitTypeAnnotation::Tuple(_)
      ) =>
    {
      return Some(Arc::new(CalcitTypeAnnotation::Number));
    }
    CalcitProc::NativeMapGet => {
      let (map_arg, key_arg) = (arg_tys.first()?, arg_tys.get(1)?);
      let unfolded_map = ctx.env.unfold_type_alias(map_arg, ctx.ns);
      let CalcitTypeAnnotation::Map(k_ty, v_ty) = unfolded_map.as_ref() else {
        ctx.type_err(
          errors,
          format!("`&map:get` expects `Map<K, V>`, got `{}`", map_arg.to_brief_string()),
        );
        return None;
      };
      let key_ok = (ctx.allow_decode_dyn && matches!(k_ty.as_ref(), CalcitTypeAnnotation::Dynamic))
        || (matches!(k_ty.as_ref(), CalcitTypeAnnotation::Never) && !contains_dynamic_type(key_arg))
        || ctx.env.is_subtype(key_arg, k_ty, ctx.ns);
      if !key_ok {
        ctx.type_err(
          errors,
          format!(
            "`&map:get` key synthesizes `{}`, expected map key type `{}`",
            key_arg.to_brief_string(),
            k_ty.to_brief_string()
          ),
        );
      }
      return Some(core_option_type(v_ty.clone()));
    }
    CalcitProc::NativeMapAssoc => {
      if !(arg_tys.len() - 1).is_multiple_of(2) {
        ctx.arity_err(
          errors,
          format!(
            "`&map:assoc` expects key/value pairs after map, got {} extra arg(s)",
            arg_tys.len() - 1
          ),
        );
        return None;
      }
      if !matches!(
        ctx.env.unfold_type_alias(arg_tys.first()?, ctx.ns).as_ref(),
        CalcitTypeAnnotation::Map(_, _)
      ) {
        ctx.type_err(
          errors,
          format!("`&map:assoc` expects `Map<K, V>`, got `{}`", arg_tys[0].to_brief_string()),
        );
        return None;
      }
      if let CalcitTypeAnnotation::Map(k, v) = ctx.env.unfold_type_alias(expected_ret_hint, ctx.ns).as_ref()
        && (ctx.allow_decode_dyn || (!contains_dynamic_type(k) && !contains_dynamic_type(v)))
      {
        return Some(expected_ret_hint.clone());
      }
      return Some(arg_tys[0].clone());
    }
    CalcitProc::NativeBufListToList if matches!(ctx.env.unfold_type_alias(expected_ret_hint, ctx.ns).as_ref(), CalcitTypeAnnotation::List(elem) if ctx.allow_decode_dyn || !contains_dynamic_type(elem)) =>
    {
      return ctx
        .check_subtype_desc(errors, arg_tys.first()?, &CalcitTypeAnnotation::BufList, "`&buf-list:to-list`")
        .then(|| expected_ret_hint.clone());
    }
    CalcitProc::NativeStructDefinition => {
      if let Some((sd, _)) = ctx.env.resolve_struct(arg_tys.first()?, ctx.ns) {
        return Some(core_option_type(Arc::new(CalcitTypeAnnotation::StructDef(sd))));
      }
      ctx.type_err(
        errors,
        format!(
          "`&struct:definition` expects nominal struct, got `{}`",
          arg_tys[0].to_brief_string()
        ),
      );
      return None;
    }
    CalcitProc::NativeStructToMap => {
      let a = arg_tys.first()?;
      if !a.is_any_struct_family() && ctx.env.resolve_struct(a, ctx.ns).is_none() {
        ctx.type_err(errors, format!("`&struct:to-map` expects struct, got `{}`", a.to_brief_string()));
        return None;
      }
      if let CalcitTypeAnnotation::Map(k, v) = ctx.env.unfold_type_alias(expected_ret_hint, ctx.ns).as_ref()
        && matches!(k.as_ref(), CalcitTypeAnnotation::Tag)
        && (ctx.allow_decode_dyn || !contains_dynamic_type(v))
      {
        return Some(expected_ret_hint.clone());
      }
    }
    CalcitProc::NativeStructAssoc | CalcitProc::NativeStructWith | CalcitProc::NativeStructWithAt | CalcitProc::NativeStructTryWith => {
      let valid = match proc {
        CalcitProc::NativeStructAssoc => arg_tys.len() == 3,
        CalcitProc::NativeStructWith => !arg_tys.is_empty() && (arg_tys.len() - 1).is_multiple_of(2),
        CalcitProc::NativeStructWithAt => !arg_tys.is_empty() && (arg_tys.len() - 1).is_multiple_of(3),
        _ => arg_tys.len() >= 3 && (arg_tys.len() - 1).is_multiple_of(2),
      };
      if !valid {
        ctx.arity_err(
          errors,
          format!("`{}` expects valid field update arguments, got {}", proc.as_ref(), arg_tys.len()),
        );
        return None;
      }
      return Some(if proc == CalcitProc::NativeStructTryWith {
        Arc::new(CalcitTypeAnnotation::TypeRef(
          Arc::from("calcit.core/Result"),
          Arc::new(vec![arg_tys[0].clone(), Arc::new(CalcitTypeAnnotation::String)]),
        ))
      } else {
        arg_tys[0].clone()
      });
    }
    CalcitProc::NativeEnumDefinition => {
      if let Some((ed, _)) = ctx.env.resolve_enum(&ctx.env.unfold_type_alias(arg_tys.first()?, ctx.ns), ctx.ns) {
        return Some(core_option_type(Arc::new(CalcitTypeAnnotation::EnumDef(ed))));
      }
    }
    CalcitProc::NativeEnum => {
      return Some(Arc::new(CalcitTypeAnnotation::enum_type(
        crate::calcit::internal_anonymous_enum_def(),
      )));
    }
    CalcitProc::NativeEnumAssoc | CalcitProc::NativeEnumNth => {
      return verify_enum_slot_proc(
        ctx,
        proc == CalcitProc::NativeEnumAssoc,
        proc.as_ref(),
        raw_args,
        arg_tys,
        label,
        errors,
      );
    }
    CalcitProc::FormatCirru | CalcitProc::FormatCirruOneLiner => {
      if !ctx.check_no_dynamic(errors, &arg_tys[0], ctx.allow_decode_dyn, &format!("{label} argument #0")) {
        return None;
      }
      if !matches!(
        ctx.env.unfold_type_alias(&arg_tys[0], ctx.ns).as_ref(),
        CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_) | CalcitTypeAnnotation::Never
      ) {
        ctx.type_err(
          errors,
          format!(
            "{label} argument #0 synthesizes `{}`, expected `List` or `Tuple`",
            arg_tys[0].to_brief_string()
          ),
        );
        return None;
      }
      if let Some(opt_ty) = arg_tys.get(1) {
        ctx.check_subtype_desc(errors, opt_ty, &CalcitTypeAnnotation::Bool, &format!("{label} argument #1"));
      }
      return Some(Arc::new(CalcitTypeAnnotation::String));
    }
    CalcitProc::NativeImplNew => {
      if arg_tys.is_empty() {
        ctx.arity_err(errors, format!("{label} expects at least 1 argument, got 0"));
        return None;
      }
      if !ctx.allow_decode_dyn && arg_tys.iter().any(|t| contains_dynamic_type(t)) {
        ctx.dyn_err(errors, format!("{label} carries unsealed `Dynamic` operand"));
        return None;
      }

      if !is_valid_impl_head_type(ctx.env, &arg_tys[0], ctx.ns, 0) {
        ctx.type_err(
          errors,
          format!(
            "{label} argument #0 must be a trait or impl name (`Trait`/`Tag`/`Symbol`/`String`), got `{}`",
            arg_tys[0].to_brief_string()
          ),
        );
        return None;
      }
      return Some(if matches!(expected_ret_hint.as_ref(), CalcitTypeAnnotation::ImplDef(_)) {
        expected_ret_hint.clone()
      } else {
        Arc::new(CalcitTypeAnnotation::OpenFamily(crate::calcit::OpenTypeFamily::ImplDef))
      });
    }
    CalcitProc::NativeListFoldlShortcut => return verify_foldl_shortcut_proc(ctx, raw_args, arg_tys, scope, label, errors),
    CalcitProc::TypeOf => return Some(Arc::new(CalcitTypeAnnotation::Tag)),
    CalcitProc::NativeEquals | CalcitProc::Identical => {
      if let (Some(a), Some(b)) = (arg_tys.first(), arg_tys.get(1))
        && !ctx.allow_decode_dyn
        && (contains_dynamic_type(a) || contains_dynamic_type(b))
      {
        ctx.dyn_err(
          errors,
          format!(
            "{label} compares unsealed dynamic operands `{}` and `{}`",
            a.to_brief_string(),
            b.to_brief_string()
          ),
        );
      }
      return Some(Arc::new(CalcitTypeAnnotation::Bool));
    }
    CalcitProc::NativeFsReadDir => {
      for (idx, actual) in [(2usize, &arg_tys[2]), (3usize, &arg_tys[3])] {
        ctx.check_subtype_desc(errors, actual, &CalcitTypeAnnotation::String, &format!("{label} argument #{idx}"));
      }
      if let Some(rec) = arg_tys.get(4) {
        ctx.check_subtype_desc(errors, rec, &CalcitTypeAnnotation::Bool, &format!("{label} argument #4"));
      }
      if let Some(ret) = crate::typed_ir::synthesize_fs_read_dir_type_from_prototypes(
        &ctx.env.unfold_type_alias(&arg_tys[0], ctx.ns),
        &ctx.env.unfold_type_alias(&arg_tys[1], ctx.ns),
      ) {
        return Some(ret);
      }
      ctx.type_err(
        errors,
        format!(
          "{label} expects `(Result-enum-def, FsPath-struct-def, ...)` prototypes, got `({}, {})`",
          arg_tys[0].to_brief_string(),
          arg_tys[1].to_brief_string()
        ),
      );
      return None;
    }
    CalcitProc::Raise | CalcitProc::Unreachable | CalcitProc::NativeUnreachable => return Some(Arc::new(CalcitTypeAnnotation::Never)),
    _ => {}
  }

  let core_key = (Arc::from(CORE_NS), Arc::from(proc.as_ref()));
  if let Some(core_schema) = CORE_STDLIB_INDEX.schemas.get(&core_key)
    && let Some(fn_sig) = core_schema.resolve_to_fn()
  {
    return check_fn_signature_call(ctx, &fn_sig, proc.arity(), true, arg_tys, expected_ret_hint, label, errors);
  }
  if let Some(proc_sig) = proc.get_type_signature() {
    check_proc_type_signature_args(ctx, &proc_sig.arg_types, arg_tys, false, label, errors);
    return Some(proc_sig.return_type.clone());
  }
  ctx.err(
    errors,
    CoreLintErrorKind::UnresolvedGlobal,
    format!("{label} has no static signature available in Typed Core"),
  );
  None
}
