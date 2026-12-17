//! Builtin `CalcitProc` call verification.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::calcit::{CORE_NS, CalcitProc, CalcitTypeAnnotation as Ty, OpenTypeFamily};
use crate::typed_ir::{TypedDefKind, TypedExpr, TypedExprKind as Kind, TypedLiteral, TypedMatchPattern};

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

pub(super) fn check_proc_type_signature_args(
  ctx: &FnVerifyCtx<'_, '_>,
  expected_args: &[Arc<Ty>],
  arg_tys: &[Arc<Ty>],
  allow_variadic_tail: bool,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) {
  for (idx, actual) in arg_tys.iter().enumerate() {
    let expected = expected_args.get(idx).or_else(|| {
      allow_variadic_tail
        .then(|| expected_args.last().filter(|t| matches!(t.as_ref(), Ty::Variadic(_))))
        .flatten()
    });
    if let Some(exp) = expected {
      let target = match exp.as_ref() {
        Ty::Variadic(inner) => inner.as_ref(),
        other => other,
      };
      if !contains_dynamic_type(target) && !target.contains_type_var() {
        ctx.check_subtype_desc(errors, actual, target, &format!("{label} argument #{idx}"));
      }
    }
  }
}

fn visit_shortcut_tails(
  expr: &TypedExpr,
  subst: &HashMap<Arc<str>, Arc<Ty>>,
  scope: &LocalScope,
  on_leaf: &mut impl FnMut(&TypedExpr, &LocalScope),
) {
  if matches!(subst_opt(&expr.ty, subst).as_ref(), Ty::Never) {
    return;
  }
  match &expr.kind {
    Kind::Do(items) => items
      .last()
      .into_iter()
      .for_each(|t| visit_shortcut_tails(t, subst, scope, on_leaf)),
    Kind::Let { binding, init, body } => {
      if let Some(tail) = body.last() {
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
    }
    Kind::If {
      then_branch, else_branch, ..
    } => {
      visit_shortcut_tails(then_branch, subst, scope, on_leaf);
      visit_shortcut_tails(else_branch, subst, scope, on_leaf);
    }
    Kind::Match { arms, .. } => {
      for arm in arms {
        let mut arm_sc = scope.clone();
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          bindings.iter().for_each(|b| {
            arm_sc.insert((b.sym.clone(), b.idx), subst_opt(&b.ty, subst));
          });
        }
        visit_shortcut_tails(&arm.body, subst, &arm_sc, on_leaf);
      }
    }
    _ => on_leaf(expr, scope),
  }
}

fn verify_foldl_shortcut_proc(
  ctx: &FnVerifyCtx<'_, '_>,
  raw_args: Option<&[TypedExpr]>,
  arg_tys: &[Arc<Ty>],
  scope: &LocalScope,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<Ty>> {
  if !ctx.check_arity(errors, label, arg_tys.len(), 4, Some(4)) {
    return None;
  }
  if !ctx.allow_decode_dyn && arg_tys.iter().any(|t| contains_dynamic_type(t)) {
    ctx.dyn_err(errors, format!("{label} carries unsealed `Dynamic` operand"));
    return None;
  }
  let elem_ty = match ctx.env.unfold_type_alias(&arg_tys[0], ctx.ns).as_ref() {
    Ty::List(e) | Ty::Set(e) => e.clone(),
    Ty::Map(k, v) => Arc::new(Ty::Tuple(Arc::new(vec![k.clone(), v.clone()]))),
    Ty::Tuple(slots) => join_homogeneous_elements(ctx, label, slots, errors)?,
    Ty::Never => Arc::new(Ty::Never),
    _ => {
      ctx.expect_type(errors, &format!("{label} collection"), &arg_tys[0], "collection");
      return None;
    }
  };
  let (init_ty, default_ty) = (&arg_tys[1], &arg_tys[2]);
  let Some(cb_sig) = ctx.env.resolve_to_fn(&arg_tys[3], ctx.ns) else {
    ctx.expect_type(errors, &format!("{label} reducer"), &arg_tys[3], "`Fn`");
    return None;
  };
  if cb_sig.rest_type.is_some() || cb_sig.arg_types.len() != 2 {
    ctx.expect_err(
      errors,
      CoreLintErrorKind::ArityMismatch,
      &format!("{label} reducer"),
      &arg_tys[3],
      "2-arg `Fn`",
    );
    return None;
  }

  let reducer = raw_args.and_then(|rs| rs.get(3)).and_then(|e| match &e.kind {
    Kind::Lambda(f) if !f.is_async && f.rest_param.is_none() && f.params.len() == 2 => {
      Some((f, ctx.ns.to_owned(), cb_sig.generics.as_ref().clone(), scope.clone()))
    }
    Kind::GlobalRef { ns, def, .. } => {
      let d = ctx.env.defs.get(&(ns.clone(), def.clone())).copied()?;
      let TypedDefKind::Function(f) = &d.kind else { return None };
      let g = ctx
        .env
        .resolve_to_fn(&d.schema, ns)
        .map(|s| s.generics.as_ref().clone())
        .unwrap_or_default();
      (!f.is_async && f.rest_param.is_none() && f.params.len() == 2).then(|| (f, ns.to_string(), g, LocalScope::new()))
    }
    _ => None,
  });

  let analyze = |extra_acc: Option<&Arc<Ty>>| {
    let (func, c_ns, poly_g, mut fn_sc) = reducer.clone()?;
    let tail = func.body.last()?;
    let mut subst = HashMap::new();
    if !poly_g.is_empty() {
      extra_acc.into_iter().chain(std::iter::once(init_ty)).for_each(|acc| {
        let _ = bind_generic_vars(ctx.env, &func.params[0].ty, acc, &poly_g, &mut subst, &c_ns);
      });
      let _ = bind_generic_vars(ctx.env, &func.params[1].ty, &elem_ty, &poly_g, &mut subst, &c_ns);
    }
    func.params.iter().for_each(|p| {
      fn_sc.insert((p.sym.clone(), p.idx), subst_opt(&p.ty, &subst));
    });
    let unresolved = unsolved_generic_names(&poly_g, &subst);
    let (mut conts, mut shorts, mut valid) = (Vec::new(), Vec::new(), true);
    let res_ty_of = |e: &TypedExpr, sc: &LocalScope| match &e.kind {
      Kind::Local { sym, idx } => sc.get(&(sym.clone(), *idx)).cloned().unwrap_or_else(|| subst_opt(&e.ty, &subst)),
      _ => subst_opt(&e.ty, &subst),
    };
    visit_shortcut_tails(tail, &subst, &fn_sc, &mut |leaf, sc| {
      let Kind::CallProc {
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
      let (ctrl, pay) = (res_ty_of(&args[0], sc), res_ty_of(&args[1], sc));
      if contains_dynamic_type(&pay) || !ctx.env.is_subtype(&ctrl, &Ty::Bool, &c_ns) {
        valid = false;
        return;
      }
      if !matches!(pay.as_ref(), Ty::Never) && !mentions_any_type_var(&pay, &unresolved) {
        match &args[0].kind {
          Kind::Literal(TypedLiteral::Bool(false)) => conts.push(pay),
          Kind::Literal(TypedLiteral::Bool(true)) => shorts.push(pay),
          _ => {
            conts.push(pay.clone());
            shorts.push(pay);
          }
        }
      }
    });
    Some((conts, shorts, valid, c_ns))
  };

  let join_with = |base: &Arc<Ty>, extra: &[Arc<Ty>]| {
    let cands: Vec<_> = std::iter::once(base.clone()).chain(extra.iter().cloned()).collect();
    join_homogeneous_elements(ctx, label, &cands, &mut Vec::new()).unwrap_or_else(|| base.clone())
  };
  let first = analyze(None);
  let acc_hint = first.as_ref().map_or_else(|| init_ty.clone(), |(c, _, _, _)| join_with(init_ty, c));
  let eff_cb = if cb_sig.generics.is_empty() {
    cb_sig.as_ref().clone()
  } else {
    let exp = simple_fn_sig(
      vec![],
      vec![acc_hint, elem_ty.clone()],
      None,
      Arc::new(Ty::enum_type(crate::calcit::internal_anonymous_enum_def())),
      HashSet::new(),
    );
    let Some(inst) = instantiate_poly_fn_against(ctx, &cb_sig, &exp, &HashSet::new(), 3, true) else {
      ctx.type_err(
        errors,
        format!("{label} polymorphic reducer `{}` failed constraints", arg_tys[3].to_brief_string()),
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
      let (eb, ab) = (eff_cb.arg_types[idx].to_brief_string(), actual.to_brief_string());
      format!("{label} reducer parameter #{idx} expects `{eb}`, {role} synthesizes `{ab}`")
    });
  }
  if !matches!(eff_cb.return_type.as_ref(), Ty::Never)
    && !eff_cb.return_type.is_any_enum_family()
    && ctx.env.resolve_enum(&eff_cb.return_type, ctx.ns).is_none()
  {
    ctx.expect_type(
      errors,
      &format!("{label} reducer return"),
      &eff_cb.return_type,
      "enum (`:: bool acc`)",
    );
  }
  let proven = !contains_dynamic_type(&res_ty)
    && !eff_cb.is_async_invocation()
    && (matches!(eff_cb.return_type.as_ref(), Ty::Never)
      || final_pass.is_some_and(|(cs, ss, ok, ns)| {
        ok && cs.iter().all(|t| ctx.env.is_subtype(t, &eff_cb.arg_types[0], &ns))
          && ss.iter().all(|t| ctx.env.is_subtype(t, &res_ty, &ns))
      }));
  Some(if proven { res_ty } else { Arc::new(Ty::Dynamic) })
}

fn is_valid_impl_head_type(env: &CoreLintEnv<'_>, ty: &Arc<Ty>, ns: &str, depth: usize) -> bool {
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
    Ty::TraitSet(_) | Ty::TraitDef(_) | Ty::OpenFamily(OpenTypeFamily::TraitDef) | Ty::Tag | Ty::Symbol | Ty::String | Ty::Never
  )
}

fn verify_enum_slot_proc(
  ctx: &FnVerifyCtx<'_, '_>,
  is_assoc: bool,
  op: &str,
  raw_args: Option<&[TypedExpr]>,
  arg_tys: &[Arc<Ty>],
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<Ty>> {
  let arity = if is_assoc { 3 } else { 2 };
  if !ctx.check_arity(errors, &format!("`{op}`"), arg_tys.len(), arity, Some(arity)) {
    return None;
  }
  let (e_arg, idx_arg) = (&arg_tys[0], &arg_tys[1]);
  let resolved = ctx.env.resolve_enum(e_arg, ctx.ns);
  if !e_arg.is_any_enum_family() && resolved.is_none() {
    ctx.type_err(errors, format!("`{op}` expects enum, got `{}`", e_arg.to_brief_string()));
    return None;
  }
  ctx.check_subtype_desc(errors, idx_arg, &Ty::Number, &format!("`{op}` index"));
  let lit_idx = raw_args.and_then(|a| a.get(1)).and_then(extract_non_negative_int_literal);

  if lit_idx == Some(0) {
    if is_assoc {
      ctx.check_subtype_desc(errors, &arg_tys[2], &Ty::Tag, &format!("`{op}` at index 0"));
      return Some(e_arg.clone());
    }
    if let Some(TypedExpr {
      kind: Kind::CallProc {
        proc: CalcitProc::NativeEnum,
        args: ca,
      },
      ..
    }) = raw_args.and_then(|a| a.first())
      && let Some(head) = ca.first()
    {
      return Some(head.ty.clone());
    }
    return Some(Arc::new(Ty::Tag));
  }

  let resolved_subst = resolved.as_ref().map(|(ed, ta)| (ed, build_type_var_subst(ed.generics(), ta)));
  if let Some((ed, subst)) = &resolved_subst
    && let Some(k) = lit_idx
    && (!is_assoc || !Ty::is_anonymous_enum_def(ed))
  {
    let slots: Vec<_> = ed
      .variants()
      .iter()
      .filter_map(|v| v.payload_types().get(k - 1).map(|pt| subst_opt(pt, subst)))
      .collect();
    if slots.is_empty() {
      ctx.enum_err(errors, format!("`{op}` index {k} is out of range for enum `{}`", ed.name()));
      return None;
    }
    if !is_assoc {
      return join_homogeneous_elements(ctx, label, &slots, errors);
    }
    if !slots.iter().all(|st| ctx.env.is_subtype(&arg_tys[2], st, ctx.ns)) {
      let (ab, en) = (arg_tys[2].to_brief_string(), ed.name());
      ctx.type_err(
        errors,
        format!("`{op}` payload `{ab}` is incompatible with slot #{} of `{en}`", k - 1),
      );
    }
    return Some(e_arg.clone());
  }

  if !is_assoc {
    if let Some((ed, subst)) = &resolved_subst
      && ed.variants().len() == 1
      && !ed.variants()[0].payload_types().is_empty()
    {
      let slots: Vec<_> = ed.variants()[0].payload_types().iter().map(|pt| subst_opt(pt, subst)).collect();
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
  if let Some((ed, subst)) = &resolved_subst
    && !Ty::is_anonymous_enum_def(ed)
  {
    let all: Vec<_> = ed
      .variants()
      .iter()
      .flat_map(|v| v.payload_types().iter().map(|pt| subst_opt(pt, subst)))
      .collect();
    if !all.is_empty()
      && !ctx.env.is_subtype(&arg_tys[2], &Ty::Tag, ctx.ns)
      && !all.iter().all(|st| ctx.env.is_subtype(&arg_tys[2], st, ctx.ns))
    {
      ctx.type_err(
        errors,
        format!(
          "`{op}` payload `{}` is incompatible with `{}`",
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
  expected_ret_hint: &Arc<Ty>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<Ty>> {
  let CallLintArgs { raw_args, arg_tys, scope } = call_args;
  if let Some(arity) = proc.arity()
    && !ctx.check_arity(errors, label, arg_tys.len(), arity.min, arity.max)
  {
    return None;
  }
  let unfold = |t: &Arc<Ty>| ctx.env.unfold_type_alias(t, ctx.ns);

  let foldl_norm: Vec<Arc<Ty>>;
  let arg_tys: &[Arc<Ty>] = if matches!(proc, CalcitProc::Foldl | CalcitProc::NativeListFoldl)
    && let Some(coll) = arg_tys.first()
    && let Some(elem) = match unfold(coll).as_ref() {
      Ty::Map(k, v) => Some(Arc::new(Ty::Tuple(Arc::new(vec![k.clone(), v.clone()])))),
      Ty::Set(item) => Some(item.clone()),
      _ => None,
    } {
    foldl_norm = std::iter::once(Arc::new(Ty::List(elem)))
      .chain(arg_tys[1..].iter().cloned())
      .collect();
    &foldl_norm
  } else {
    arg_tys
  };

  match proc {
    CalcitProc::List | CalcitProc::Set => {
      let elem = join_homogeneous_elements(ctx, label, arg_tys, errors)?;
      return Some(Arc::new(if proc == CalcitProc::List { Ty::List(elem) } else { Ty::Set(elem) }));
    }
    CalcitProc::AtomDeref => {
      if let Ty::Ref(inner, _) = unfold(arg_tys.first()?).as_ref() {
        return Some(inner.clone());
      }
      ctx.expect_type(errors, "`deref` (`@`)", &arg_tys[0], "`Ref<T>`");
      return None;
    }
    CalcitProc::Ref => {
      let first = arg_tys.first()?;
      if let Ty::Ref(exp, _) = unfold(expected_ret_hint).as_ref()
        && !contains_dynamic_type(exp)
        && ctx.env.is_subtype(first, exp, ctx.ns)
      {
        return Some(expected_ret_hint.clone());
      }
      return Some(Arc::new(Ty::Ref(first.clone(), Default::default())));
    }
    CalcitProc::NativeListNth => {
      let (list_arg, idx_arg) = (arg_tys.first()?, arg_tys.get(1)?);
      ctx.check_subtype_desc(errors, idx_arg, &Ty::Number, "`&list:nth` index");
      match unfold(list_arg).as_ref() {
        Ty::List(elem) => return Some(elem.clone()),
        Ty::Tuple(items) => {
          if let Some(Kind::Literal(TypedLiteral::Number(n))) = raw_args.and_then(|a| a.get(1)).map(|e| &e.kind) {
            if *n >= 0.0 && n.fract() == 0.0 {
              if let Some(slot) = items.get(*n as usize) {
                return Some(slot.clone());
              }
              ctx.type_err(errors, format!("`&list:nth` tuple index {n} out of bounds (len {})", items.len()));
            } else {
              ctx.type_err(errors, format!("`&list:nth` tuple index `{n}` must be a non-negative integer"));
            }
            return None;
          }
          return join_homogeneous_elements(ctx, label, items, errors);
        }
        _ => {
          ctx.expect_type(errors, "`&list:nth`", list_arg, "`List<T>`");
          return None;
        }
      }
    }
    CalcitProc::NativeListCount if matches!(unfold(arg_tys.first()?).as_ref(), Ty::Tuple(_)) => return Some(Arc::new(Ty::Number)),
    CalcitProc::NativeMapGet => {
      let (map_arg, key_arg) = (arg_tys.first()?, arg_tys.get(1)?);
      let u_map = unfold(map_arg);
      let Ty::Map(k_ty, v_ty) = u_map.as_ref() else {
        ctx.expect_type(errors, "`&map:get`", map_arg, "`Map<K, V>`");
        return None;
      };
      if !((ctx.allow_decode_dyn && matches!(k_ty.as_ref(), Ty::Dynamic))
        || (matches!(k_ty.as_ref(), Ty::Never) && !contains_dynamic_type(key_arg))
        || ctx.env.is_subtype(key_arg, k_ty, ctx.ns))
      {
        ctx.expect_ty(errors, CoreLintErrorKind::TypeMismatch, "`&map:get` key", key_arg, k_ty);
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
      if !matches!(unfold(arg_tys.first()?).as_ref(), Ty::Map(_, _)) {
        ctx.expect_type(errors, "`&map:assoc`", &arg_tys[0], "`Map<K, V>`");
        return None;
      }
      if let Ty::Map(k, v) = unfold(expected_ret_hint).as_ref()
        && (ctx.allow_decode_dyn || (!contains_dynamic_type(k) && !contains_dynamic_type(v)))
      {
        return Some(expected_ret_hint.clone());
      }
      return Some(arg_tys[0].clone());
    }
    CalcitProc::NativeBufListToList if matches!(unfold(expected_ret_hint).as_ref(), Ty::List(e) if ctx.allow_decode_dyn || !contains_dynamic_type(e)) =>
    {
      return ctx
        .check_subtype_desc(errors, arg_tys.first()?, &Ty::BufList, "`&buf-list:to-list`")
        .then(|| expected_ret_hint.clone());
    }
    CalcitProc::NativeStructDefinition => {
      if let Some((sd, _)) = ctx.env.resolve_struct(arg_tys.first()?, ctx.ns) {
        return Some(core_option_type(Arc::new(Ty::StructDef(sd))));
      }
      ctx.expect_type(errors, "`&struct:definition`", &arg_tys[0], "nominal struct");
      return None;
    }
    CalcitProc::NativeStructToMap => {
      let a = arg_tys.first()?;
      if !a.is_any_struct_family() && ctx.env.resolve_struct(a, ctx.ns).is_none() {
        ctx.type_err(errors, format!("`&struct:to-map` expects struct, got `{}`", a.to_brief_string()));
        return None;
      }
      if let Ty::Map(k, v) = unfold(expected_ret_hint).as_ref()
        && matches!(k.as_ref(), Ty::Tag)
        && (ctx.allow_decode_dyn || !contains_dynamic_type(v))
      {
        return Some(expected_ret_hint.clone());
      }
    }
    CalcitProc::NativeStructAssoc | CalcitProc::NativeStructWith | CalcitProc::NativeStructWithAt | CalcitProc::NativeStructTryWith => {
      let step = if proc == CalcitProc::NativeStructWithAt { 3 } else { 2 };
      let ok = !arg_tys.is_empty()
        && (arg_tys.len() - 1).is_multiple_of(step)
        && (proc != CalcitProc::NativeStructAssoc || arg_tys.len() == 3)
        && (proc != CalcitProc::NativeStructTryWith || arg_tys.len() >= 3);
      if !ok {
        ctx.arity_err(
          errors,
          format!("`{}` expects valid field update arguments, got {}", proc.as_ref(), arg_tys.len()),
        );
        return None;
      }
      return Some(if proc == CalcitProc::NativeStructTryWith {
        Arc::new(Ty::TypeRef(
          Arc::from("calcit.core/Result"),
          Arc::new(vec![arg_tys[0].clone(), Arc::new(Ty::String)]),
        ))
      } else {
        arg_tys[0].clone()
      });
    }
    CalcitProc::NativeEnumDefinition => {
      if let Some((ed, _)) = ctx.env.resolve_enum(&unfold(arg_tys.first()?), ctx.ns) {
        return Some(core_option_type(Arc::new(Ty::EnumDef(ed))));
      }
    }
    CalcitProc::NativeEnum => return Some(Arc::new(Ty::enum_type(crate::calcit::internal_anonymous_enum_def()))),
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
      if !matches!(unfold(&arg_tys[0]).as_ref(), Ty::List(_) | Ty::Tuple(_) | Ty::Never) {
        ctx.expect_type(errors, &format!("{label} argument #0"), &arg_tys[0], "`List` or `Tuple`");
        return None;
      }
      if let Some(opt_ty) = arg_tys.get(1) {
        ctx.check_subtype_desc(errors, opt_ty, &Ty::Bool, &format!("{label} argument #1"));
      }
      return Some(Arc::new(Ty::String));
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
        ctx.expect_type(errors, &format!("{label} argument #0"), &arg_tys[0], "trait or impl name");
        return None;
      }
      return Some(if matches!(expected_ret_hint.as_ref(), Ty::ImplDef(_)) {
        expected_ret_hint.clone()
      } else {
        Arc::new(Ty::OpenFamily(OpenTypeFamily::ImplDef))
      });
    }
    CalcitProc::NativeListFoldlShortcut => return verify_foldl_shortcut_proc(ctx, raw_args, arg_tys, scope, label, errors),
    CalcitProc::TypeOf => return Some(Arc::new(Ty::Tag)),
    CalcitProc::NativeFsReadDir => {
      ctx.check_subtype_desc(errors, &arg_tys[2], &Ty::String, &format!("{label} argument #2"));
      ctx.check_subtype_desc(errors, &arg_tys[3], &Ty::String, &format!("{label} argument #3"));
      if let Some(rec) = arg_tys.get(4) {
        ctx.check_subtype_desc(errors, rec, &Ty::Bool, &format!("{label} argument #4"));
      }
      if let Some(ret) = crate::typed_ir::synthesize_fs_read_dir_type_from_prototypes(&unfold(&arg_tys[0]), &unfold(&arg_tys[1])) {
        return Some(ret);
      }
      ctx.type_err(errors, format!("{label} expects `(Result, FsPath, ...)` prototypes"));
      return None;
    }
    CalcitProc::Raise | CalcitProc::Unreachable | CalcitProc::NativeUnreachable => return Some(Arc::new(Ty::Never)),
    _ => {}
  }

  let core_key = (Arc::from(CORE_NS), Arc::from(proc.as_ref()));
  if let Some(cs) = CORE_STDLIB_INDEX.schemas.get(&core_key)
    && let Some(fn_sig) = cs.resolve_to_fn()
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
