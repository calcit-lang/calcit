//! Builtin `CalcitProc` call verification.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::calcit::{CORE_NS, CalcitProc, CalcitTypeAnnotation as Ty, OpenTypeFamily};
use crate::typed_ir::{TypedDefKind, TypedExpr, TypedExprKind as Kind, TypedLiteral, TypedMatchPattern};

use super::CoreLintErrorKind as ErrKind;
use super::calls::CallLintArgs;
use super::defs::{Linter, LocalScope};
use super::env::CoreLintEnv;
use super::generics::{
  bind_generic_vars, build_type_var_subst, extract_non_negative_int_literal, instantiate_poly_fn_against, mentions_any_type_var,
  subst_opt,
};
use super::methods::unsolved_generic_names;
use super::stdlib::CORE_STDLIB_INDEX;
use super::subtype::{contains_dynamic_type, core_option_type, simple_fn_sig};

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
        let bound = if contains_dynamic_type(&bt) && !contains_dynamic_type(&it) {
          it
        } else {
          bt
        };
        inner.insert((binding.sym.clone(), binding.idx), bound);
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

impl Linter<'_, '_> {
  pub(super) fn check_proc_type_signature_args(
    &mut self,
    expected_args: &[Arc<Ty>],
    arg_tys: &[Arc<Ty>],
    allow_var: bool,
    label: &str,
  ) {
    let var_tail = allow_var
      .then(|| expected_args.last().filter(|t| matches!(t.as_ref(), Ty::Variadic(_))))
      .flatten();
    for (idx, actual) in arg_tys.iter().enumerate() {
      if let Some(exp) = expected_args.get(idx).or(var_tail) {
        let target = match exp.as_ref() {
          Ty::Variadic(inner) => inner.as_ref(),
          other => other,
        };
        if !contains_dynamic_type(target) && !target.contains_type_var() {
          self.check_subtype_desc(actual, target, &format!("{label} argument #{idx}"));
        }
      }
    }
  }

  fn verify_foldl_shortcut_proc(
    &mut self,
    raw_args: Option<&[TypedExpr]>,
    arg_tys: &[Arc<Ty>],
    scope: &LocalScope,
    label: &str,
  ) -> Option<Arc<Ty>> {
    if !self.check_arity(label, arg_tys.len(), 4, Some(4)) {
      return None;
    }
    if !self.allow_decode_dyn && arg_tys.iter().any(|t| contains_dynamic_type(t)) {
      return self.fail(ErrKind::DynamicLeakage, format!("{label} carries unsealed `Dynamic` operand"));
    }
    let (env, ns, ctx) = (self.env, self.ns, self.ctx);
    let elem_ty = match env.unfold_type_alias(&arg_tys[0], ns).as_ref() {
      Ty::List(e) | Ty::Set(e) => e.clone(),
      Ty::Map(k, v) => Arc::new(Ty::Tuple(Arc::new(vec![k.clone(), v.clone()]))),
      Ty::Tuple(slots) => self.join_homogeneous_elements(label, slots)?,
      Ty::Never => Arc::new(Ty::Never),
      _ => return self.fail_expect_type(&format!("{label} collection"), &arg_tys[0], "collection"),
    };
    let (init_ty, default_ty) = (&arg_tys[1], &arg_tys[2]);
    let cb_sig = env
      .resolve_to_fn(&arg_tys[3], ns)
      .or_else(|| self.fail_expect_type(&format!("{label} reducer"), &arg_tys[3], "`Fn`"))?;
    if cb_sig.rest_type.is_some() || cb_sig.arg_types.len() != 2 {
      return self.fail_expect(ErrKind::ArityMismatch, &format!("{label} reducer"), &arg_tys[3], "2-arg `Fn`");
    }
    let reducer = raw_args.and_then(|rs| rs.get(3)).and_then(|e| match &e.kind {
      Kind::Lambda(f) if !f.is_async && f.rest_param.is_none() && f.params.len() == 2 => {
        Some((f, ns.to_owned(), cb_sig.generics.as_ref().clone(), scope.clone()))
      }
      Kind::GlobalRef { ns: g_ns, def, .. } => {
        let d = env.defs.get(&(g_ns.clone(), def.clone())).copied()?;
        let TypedDefKind::Function(f) = &d.kind else { return None };
        let g = env
          .resolve_to_fn(&d.schema, g_ns)
          .map(|s| s.generics.as_ref().clone())
          .unwrap_or_default();
        (!f.is_async && f.rest_param.is_none() && f.params.len() == 2).then(|| (f, g_ns.to_string(), g, LocalScope::new()))
      }
      _ => None,
    });
    let analyze = |extra_acc: Option<&Arc<Ty>>| {
      let (func, c_ns, poly_g, mut fn_sc) = reducer.clone()?;
      let tail = func.body.last()?;
      let mut subst = HashMap::new();
      if !poly_g.is_empty() {
        for acc in extra_acc.into_iter().chain([init_ty]) {
          let _ = bind_generic_vars(env, &func.params[0].ty, acc, &poly_g, &mut subst, &c_ns);
        }
        let _ = bind_generic_vars(env, &func.params[1].ty, &elem_ty, &poly_g, &mut subst, &c_ns);
      }
      func.params.iter().for_each(|p| {
        fn_sc.insert((p.sym.clone(), p.idx), subst_opt(&p.ty, &subst));
      });
      let unresolved = unsolved_generic_names(&poly_g, &subst);
      let (mut conts, mut shorts, mut valid) = (Vec::new(), Vec::new(), true);
      visit_shortcut_tails(tail, &subst, &fn_sc, &mut |leaf, sc| {
        let Kind::CallProc {
          proc: CalcitProc::NativeEnum,
          args,
        } = &leaf.kind
        else {
          valid = false;
          return;
        };
        let [ctrl_e, pay_e] = args.as_slice() else {
          valid = false;
          return;
        };
        let res = |e: &TypedExpr| match &e.kind {
          Kind::Local { sym, idx } => sc.get(&(sym.clone(), *idx)).cloned().unwrap_or_else(|| subst_opt(&e.ty, &subst)),
          _ => subst_opt(&e.ty, &subst),
        };
        let (ctrl, pay) = (res(ctrl_e), res(pay_e));
        if contains_dynamic_type(&pay) || !env.is_subtype(&ctrl, &Ty::Bool, &c_ns) {
          valid = false;
          return;
        }
        if !matches!(pay.as_ref(), Ty::Never) && !mentions_any_type_var(&pay, &unresolved) {
          match &ctrl_e.kind {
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
      extra
        .iter()
        .try_fold(base.clone(), |acc, ty| env.join_types(&acc, ty, ns))
        .unwrap_or_else(|| base.clone())
    };
    let first = analyze(None);
    let acc_hint = first.as_ref().map_or_else(|| init_ty.clone(), |(c, _, _, _)| join_with(init_ty, c));
    let eff_cb = if cb_sig.generics.is_empty() {
      cb_sig.as_ref().clone()
    } else {
      let anon = Arc::new(Ty::enum_type(crate::calcit::internal_anonymous_enum_def()));
      let exp = simple_fn_sig(vec![], vec![acc_hint, elem_ty.clone()], None, anon, HashSet::new());
      let Some(inst) = instantiate_poly_fn_against(ctx, &cb_sig, &exp, &HashSet::new(), 3, true) else {
        return self.fail_type(format!(
          "{label} polymorphic reducer `{}` failed constraints",
          arg_tys[3].to_brief_string()
        ));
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
      let exp = &eff_cb.arg_types[idx];
      self.check_subtype(actual, exp, || {
        let (eb, ab) = (exp.to_brief_string(), actual.to_brief_string());
        format!("{label} reducer parameter #{idx} expects `{eb}`, {role} synthesizes `{ab}`")
      });
    }
    let ret = &eff_cb.return_type;
    if !matches!(ret.as_ref(), Ty::Never) && !ret.is_any_enum_family() && env.resolve_enum(ret, ns).is_none() {
      self.expect_type(&format!("{label} reducer return"), ret, "enum (`:: bool acc`)");
    }
    let proven = !contains_dynamic_type(&res_ty)
      && !eff_cb.is_async_invocation()
      && (matches!(ret.as_ref(), Ty::Never)
        || final_pass.is_some_and(|(cs, ss, ok, c_ns)| {
          ok && cs.iter().all(|t| env.is_subtype(t, &eff_cb.arg_types[0], &c_ns))
            && ss.iter().all(|t| env.is_subtype(t, &res_ty, &c_ns))
        }));
    Some(if proven { res_ty } else { Arc::new(Ty::Dynamic) })
  }

  fn verify_enum_slot_proc(
    &mut self,
    is_assoc: bool,
    op: &str,
    raw_args: Option<&[TypedExpr]>,
    arg_tys: &[Arc<Ty>],
    label: &str,
  ) -> Option<Arc<Ty>> {
    let arity = if is_assoc { 3 } else { 2 };
    if !self.check_arity(&format!("`{op}`"), arg_tys.len(), arity, Some(arity)) {
      return None;
    }
    let (e_arg, idx_arg) = (&arg_tys[0], &arg_tys[1]);
    let resolved = self.env.resolve_enum(e_arg, self.ns);
    if !e_arg.is_any_enum_family() && resolved.is_none() {
      return self.fail_expect_type(&format!("`{op}`"), e_arg, "enum");
    }
    self.check_subtype_desc(idx_arg, &Ty::Number, &format!("`{op}` index"));
    let lit_idx = raw_args.and_then(|a| a.get(1)).and_then(extract_non_negative_int_literal);
    if lit_idx == Some(0) {
      if is_assoc {
        self.check_subtype_desc(&arg_tys[2], &Ty::Tag, &format!("`{op}` at index 0"));
        return Some(e_arg.clone());
      }
      if let Some(Kind::CallProc {
        proc: CalcitProc::NativeEnum,
        args,
      }) = raw_args.and_then(|a| a.first()).map(|e| &e.kind)
        && let Some(head) = args.first()
      {
        return Some(head.ty.clone());
      }
      return Some(Arc::new(Ty::Tag));
    }

    let resolved_subst = resolved.as_ref().map(|(ed, ta)| (ed, build_type_var_subst(ed.generics(), ta)));
    let collect_slots = |ed: &crate::calcit::CalcitEnumDef, subst: &HashMap<Arc<str>, Arc<Ty>>, slot: Option<usize>| -> Vec<Arc<Ty>> {
      ed.variants()
        .iter()
        .flat_map(|v| match slot {
          Some(k) => v.payload_types().get(k).into_iter().collect::<Vec<_>>(),
          None => v.payload_types().iter().collect(),
        })
        .map(|p| subst_opt(p, subst))
        .collect()
    };
    if let Some((ed, subst)) = &resolved_subst
      && let Some(k) = lit_idx
      && (!is_assoc || !Ty::is_anonymous_enum_def(ed))
    {
      let slots = collect_slots(ed, subst, Some(k - 1));
      if slots.is_empty() {
        return self.fail(
          ErrKind::InvalidEnumOp,
          format!("`{op}` index {k} is out of range for enum `{}`", ed.name()),
        );
      }
      if !is_assoc {
        return self.join_homogeneous_elements(label, &slots);
      }
      if !slots.iter().all(|st| self.env.is_subtype(&arg_tys[2], st, self.ns)) {
        let (ab, en) = (arg_tys[2].to_brief_string(), ed.name());
        self.type_err(format!("`{op}` payload `{ab}` is incompatible with slot #{} of `{en}`", k - 1));
      }
      return Some(e_arg.clone());
    }
    if !is_assoc {
      if let Some((ed, subst)) = &resolved_subst
        && ed.variants().len() == 1
        && !ed.variants()[0].payload_types().is_empty()
      {
        return self.join_homogeneous_elements(label, &collect_slots(ed, subst, None));
      }
      let eb = e_arg.to_brief_string();
      return self.fail(
        ErrKind::InvalidEnumOp,
        format!("`{op}` on `{eb}` cannot statically synthesize a closed slot type without `match`"),
      );
    }
    if let Some((ed, subst)) = &resolved_subst
      && !Ty::is_anonymous_enum_def(ed)
    {
      let all = collect_slots(ed, subst, None);
      if !all.is_empty()
        && !self.env.is_subtype(&arg_tys[2], &Ty::Tag, self.ns)
        && !all.iter().all(|st| self.env.is_subtype(&arg_tys[2], st, self.ns))
      {
        let (ab, en) = (arg_tys[2].to_brief_string(), ed.name());
        self.type_err(format!("`{op}` payload `{ab}` is incompatible with `{en}`"));
      }
    }
    Some(e_arg.clone())
  }

  pub(super) fn verify_proc_call(
    &mut self,
    proc: CalcitProc,
    call_args: CallLintArgs<'_>,
    hint: &Arc<Ty>,
    label: &str,
  ) -> Option<Arc<Ty>> {
    let CallLintArgs { raw_args, arg_tys, scope } = call_args;
    if let Some(arity) = proc.arity()
      && !self.check_arity(label, arg_tys.len(), arity.min, arity.max)
    {
      return None;
    }
    let (env, ns) = (self.env, self.ns);
    let foldl_norm: Vec<Arc<Ty>>;
    let arg_tys: &[Arc<Ty>] = if matches!(proc, CalcitProc::Foldl | CalcitProc::NativeListFoldl)
      && let Some(coll) = arg_tys.first()
      && let Some(elem) = match env.unfold_type_alias(coll, ns).as_ref() {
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
        let elem = self.join_homogeneous_elements(label, arg_tys)?;
        return Some(Arc::new(if proc == CalcitProc::List { Ty::List(elem) } else { Ty::Set(elem) }));
      }
      CalcitProc::AtomDeref => {
        if let Ty::Ref(inner, _) = env.unfold_type_alias(arg_tys.first()?, ns).as_ref() {
          return Some(inner.clone());
        }
        return self.fail_expect_type("`deref` (`@`)", &arg_tys[0], "`Ref<T>`");
      }
      CalcitProc::Ref => {
        let first = arg_tys.first()?;
        if let Ty::Ref(exp, _) = env.unfold_type_alias(hint, ns).as_ref()
          && !contains_dynamic_type(exp)
          && env.is_subtype(first, exp, ns)
        {
          return Some(hint.clone());
        }
        return Some(Arc::new(Ty::Ref(first.clone(), Default::default())));
      }
      CalcitProc::NativeListNth => {
        let (list_arg, idx_arg) = (arg_tys.first()?, arg_tys.get(1)?);
        self.check_subtype_desc(idx_arg, &Ty::Number, "`&list:nth` index");
        match env.unfold_type_alias(list_arg, ns).as_ref() {
          Ty::List(elem) => return Some(elem.clone()),
          Ty::Tuple(items) => {
            if let Some(Kind::Literal(TypedLiteral::Number(n))) = raw_args.and_then(|a| a.get(1)).map(|e| &e.kind) {
              if *n >= 0.0 && n.fract() == 0.0 {
                return items
                  .get(*n as usize)
                  .cloned()
                  .or_else(|| self.fail_type(format!("`&list:nth` tuple index {n} out of bounds (len {})", items.len())));
              }
              return self.fail_type(format!("`&list:nth` tuple index `{n}` must be a non-negative integer"));
            }
            return self.join_homogeneous_elements(label, items);
          }
          _ => return self.fail_expect_type("`&list:nth`", list_arg, "`List<T>`"),
        }
      }
      CalcitProc::NativeListCount if matches!(env.unfold_type_alias(arg_tys.first()?, ns).as_ref(), Ty::Tuple(_)) => {
        return Some(Arc::new(Ty::Number));
      }
      CalcitProc::NativeMapGet => {
        let (map_arg, key_arg) = (arg_tys.first()?, arg_tys.get(1)?);
        let u_map = env.unfold_type_alias(map_arg, ns);
        let Ty::Map(k_ty, v_ty) = u_map.as_ref() else {
          return self.fail_expect_type("`&map:get`", map_arg, "`Map<K, V>`");
        };
        let key_ok = (self.allow_decode_dyn && matches!(k_ty.as_ref(), Ty::Dynamic))
          || (matches!(k_ty.as_ref(), Ty::Never) && !contains_dynamic_type(key_arg))
          || env.is_subtype(key_arg, k_ty, ns);
        if !key_ok {
          self.expect_ty(ErrKind::TypeMismatch, "`&map:get` key", key_arg, k_ty);
        }
        return Some(core_option_type(v_ty.clone()));
      }
      CalcitProc::NativeMapAssoc => {
        let extra = arg_tys.len() - 1;
        if !extra.is_multiple_of(2) {
          return self.fail_arity(format!("`&map:assoc` expects key/value pairs after map, got {extra} extra arg(s)"));
        }
        if !matches!(env.unfold_type_alias(arg_tys.first()?, ns).as_ref(), Ty::Map(_, _)) {
          return self.fail_expect_type("`&map:assoc`", &arg_tys[0], "`Map<K, V>`");
        }
        let hint_ok = matches!(env.unfold_type_alias(hint, ns).as_ref(), Ty::Map(k, v) if self.allow_decode_dyn || (!contains_dynamic_type(k) && !contains_dynamic_type(v)));
        return Some(if hint_ok { hint.clone() } else { arg_tys[0].clone() });
      }
      CalcitProc::NativeBufListToList if matches!(env.unfold_type_alias(hint, ns).as_ref(), Ty::List(e) if self.allow_decode_dyn || !contains_dynamic_type(e)) =>
      {
        return self
          .check_subtype_desc(arg_tys.first()?, &Ty::BufList, "`&buf-list:to-list`")
          .then(|| hint.clone());
      }
      CalcitProc::NativeStructDefinition => {
        if let Some((sd, _)) = env.resolve_struct(arg_tys.first()?, ns) {
          return Some(core_option_type(Arc::new(Ty::StructDef(sd))));
        }
        return self.fail_expect_type("`&struct:definition`", &arg_tys[0], "nominal struct");
      }
      CalcitProc::NativeStructToMap => {
        let a = arg_tys.first()?;
        if !a.is_any_struct_family() && env.resolve_struct(a, ns).is_none() {
          return self.fail_expect_type("`&struct:to-map`", a, "struct");
        }
        if matches!(env.unfold_type_alias(hint, ns).as_ref(), Ty::Map(k, v) if matches!(k.as_ref(), Ty::Tag) && (self.allow_decode_dyn || !contains_dynamic_type(v)))
        {
          return Some(hint.clone());
        }
      }
      CalcitProc::NativeStructAssoc
      | CalcitProc::NativeStructWith
      | CalcitProc::NativeStructWithAt
      | CalcitProc::NativeStructTryWith => {
        let step = if proc == CalcitProc::NativeStructWithAt { 3 } else { 2 };
        let ok = !arg_tys.is_empty()
          && (arg_tys.len() - 1).is_multiple_of(step)
          && (proc != CalcitProc::NativeStructAssoc || arg_tys.len() == 3)
          && (proc != CalcitProc::NativeStructTryWith || arg_tys.len() >= 3);
        if !ok {
          return self.fail_arity(format!(
            "`{}` expects valid field update arguments, got {}",
            proc.as_ref(),
            arg_tys.len()
          ));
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
        if let Some((ed, _)) = env.resolve_enum(&env.unfold_type_alias(arg_tys.first()?, ns), ns) {
          return Some(core_option_type(Arc::new(Ty::EnumDef(ed))));
        }
      }
      CalcitProc::NativeEnum => return Some(Arc::new(Ty::enum_type(crate::calcit::internal_anonymous_enum_def()))),
      CalcitProc::NativeEnumAssoc | CalcitProc::NativeEnumNth => {
        return self.verify_enum_slot_proc(proc == CalcitProc::NativeEnumAssoc, proc.as_ref(), raw_args, arg_tys, label);
      }
      CalcitProc::FormatCirru | CalcitProc::FormatCirruOneLiner => {
        if !self.check_no_dynamic(&arg_tys[0], self.allow_decode_dyn, &format!("{label} argument #0")) {
          return None;
        }
        if !matches!(
          env.unfold_type_alias(&arg_tys[0], ns).as_ref(),
          Ty::List(_) | Ty::Tuple(_) | Ty::Never
        ) {
          return self.fail_expect_type(&format!("{label} argument #0"), &arg_tys[0], "`List` or `Tuple`");
        }
        if let Some(opt_ty) = arg_tys.get(1) {
          self.check_subtype_desc(opt_ty, &Ty::Bool, &format!("{label} argument #1"));
        }
        return Some(Arc::new(Ty::String));
      }
      CalcitProc::NativeImplNew => {
        if arg_tys.is_empty() {
          return self.fail_arity(format!("{label} expects at least 1 argument, got 0"));
        }
        if !self.allow_decode_dyn && arg_tys.iter().any(|t| contains_dynamic_type(t)) {
          return self.fail(ErrKind::DynamicLeakage, format!("{label} carries unsealed `Dynamic` operand"));
        }
        if !is_valid_impl_head_type(env, &arg_tys[0], ns, 0) {
          return self.fail_expect_type(&format!("{label} argument #0"), &arg_tys[0], "trait or impl name");
        }
        return Some(if matches!(hint.as_ref(), Ty::ImplDef(_)) {
          hint.clone()
        } else {
          Arc::new(Ty::OpenFamily(OpenTypeFamily::ImplDef))
        });
      }
      CalcitProc::NativeListFoldlShortcut => return self.verify_foldl_shortcut_proc(raw_args, arg_tys, scope, label),
      CalcitProc::TypeOf => return Some(Arc::new(Ty::Tag)),
      CalcitProc::NativeFsReadDir => {
        self.check_subtype_desc(&arg_tys[2], &Ty::String, &format!("{label} argument #2"));
        self.check_subtype_desc(&arg_tys[3], &Ty::String, &format!("{label} argument #3"));
        if let Some(rec) = arg_tys.get(4) {
          self.check_subtype_desc(rec, &Ty::Bool, &format!("{label} argument #4"));
        }
        let (p0, p1) = (env.unfold_type_alias(&arg_tys[0], ns), env.unfold_type_alias(&arg_tys[1], ns));
        return crate::typed_ir::synthesize_fs_read_dir_type_from_prototypes(&p0, &p1)
          .or_else(|| self.fail_type(format!("{label} expects `(Result, FsPath, ...)` prototypes")));
      }
      CalcitProc::Raise | CalcitProc::Unreachable | CalcitProc::NativeUnreachable => return Some(Arc::new(Ty::Never)),
      _ => {}
    }

    let core_key = (Arc::from(CORE_NS), Arc::from(proc.as_ref()));
    if let Some(cs) = CORE_STDLIB_INDEX.schemas.get(&core_key)
      && let Some(fn_sig) = cs.resolve_to_fn()
    {
      return self.check_fn_signature_call(&fn_sig, proc.arity(), true, arg_tys, hint, label);
    }
    if let Some(proc_sig) = proc.get_type_signature() {
      self.check_proc_type_signature_args(&proc_sig.arg_types, arg_tys, false, label);
      return Some(proc_sig.return_type.clone());
    }
    self.fail(
      ErrKind::UnresolvedGlobal,
      format!("{label} has no static signature available in Typed Core"),
    )
  }
}
