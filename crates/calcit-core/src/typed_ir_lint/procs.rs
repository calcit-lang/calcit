//! Builtin `CalcitProc` call verification.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::calcit::type_annotation::unsolved_generic_names;
use crate::calcit::{CORE_NS, CalcitFnTypeAnnotation, CalcitProc, CalcitTypeAnnotation as Ty, OpenTypeFamily};
use crate::typed_ir::{TypedDefKind, TypedExpr, TypedExprKind as Kind, TypedLiteral};

use super::CoreLintErrorKind as ErrKind;
use super::calls::CallLintArgs;
use super::defs::{Linter, LocalScope};
use super::env::CoreLintEnv;
use super::generics::{bind_generic_vars, build_type_var_subst, instantiate_poly_fn_against, mentions_any_type_var};
use super::methods::prepend_ty;
use super::stdlib::CORE_STDLIB_INDEX;

fn collect_shortcut_tails(
  env: &CoreLintEnv<'_>,
  c_ns: &str,
  expr: &TypedExpr,
  subst: &HashMap<Arc<str>, Arc<Ty>>,
  scope: &LocalScope,
  unresolved: &HashSet<String>,
  out: &mut (Vec<Arc<Ty>>, Vec<Arc<Ty>>),
) -> bool {
  crate::typed_ir::visit_shortcut_fold_tails(expr, scope, &|t| Ty::subst_type_vars_opt(t, subst), &mut |ctrl_expr, ctrl, pay| {
    if pay.contains_dynamic() || !env.is_subtype(ctrl, &Ty::Bool, c_ns) {
      return false;
    }
    if !matches!(pay.as_ref(), Ty::Never) && !mentions_any_type_var(pay, unresolved) {
      if !matches!(&ctrl_expr.kind, Kind::Literal(TypedLiteral::Bool(true))) {
        out.0.push(pay.clone());
      }
      if !matches!(&ctrl_expr.kind, Kind::Literal(TypedLiteral::Bool(false))) {
        out.1.push(pay.clone());
      }
    }
    true
  })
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
  u.is_valid_impl_head_leaf()
}

impl Linter<'_, '_> {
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
    if !self.allow_decode_dyn && arg_tys.iter().any(|t| t.contains_dynamic()) {
      return self.fail(ErrKind::DynamicLeakage, format!("{label} carries unsealed `Dynamic` operand"));
    }
    let (env, ns, ctx) = (self.env, self.ns, self.ctx);
    let u_coll = env.unfold_type_alias(&arg_tys[0], ns);
    let elem_ty = if let Some(e) = u_coll.collection_fold_item_type() {
      e
    } else {
      match u_coll.as_ref() {
        Ty::Tuple(slots) => self.join_homogeneous_elements(label, slots)?,
        Ty::Never => Arc::new(Ty::Never),
        _ => return self.fail_expect_type(&format!("{label} collection"), &arg_tys[0], "collection"),
      }
    };
    let (init_ty, default_ty) = (&arg_tys[1], &arg_tys[2]);
    let cb_sig = env
      .resolve_to_fn(&arg_tys[3], ns)
      .or_else(|| self.fail_expect_type(&format!("{label} reducer"), &arg_tys[3], "`Fn`"))?;
    if cb_sig.rest_type.is_some() || cb_sig.arg_types.len() != 2 {
      return self.fail_expect(ErrKind::ArityMismatch, &format!("{label} reducer"), &arg_tys[3], "2-arg `Fn`");
    }
    let reducer = raw_args.and_then(|rs| rs.get(3)).and_then(|e| match &e.kind {
      Kind::Lambda(f) if f.is_shortcut_reducer() => Some((f, ns.to_owned(), cb_sig.generics.as_ref().clone(), scope.clone())),
      Kind::GlobalRef { ns: g_ns, def, .. } => {
        let d = env.defs.get(&(g_ns.clone(), def.clone())).copied()?;
        let TypedDefKind::Function(f) = &d.kind else { return None };
        let g = env
          .resolve_to_fn(&d.schema, g_ns)
          .map(|s| s.generics.as_ref().clone())
          .unwrap_or_default();
        f.is_shortcut_reducer().then(|| (f, g_ns.to_string(), g, LocalScope::new()))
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
        fn_sc.insert((p.sym.clone(), p.idx), Ty::subst_type_vars_opt(&p.ty, &subst));
      });
      let unresolved = unsolved_generic_names(&poly_g, &subst);
      let mut out = (Vec::new(), Vec::new());
      let ok = collect_shortcut_tails(env, &c_ns, tail, &subst, &fn_sc, &unresolved, &mut out);
      Some((out.0, out.1, ok, c_ns))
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
      let exp = CalcitFnTypeAnnotation::simple(
        vec![],
        vec![acc_hint, elem_ty.clone()],
        None,
        Ty::anonymous_enum_type(),
        HashSet::new(),
      );
      let Some(inst) = instantiate_poly_fn_against(ctx, &cb_sig, &exp, &HashSet::new(), 3, true) else {
        let rb = arg_tys[3].to_brief_string();
        return self.fail_type(format!("{label} polymorphic reducer `{rb}` failed constraints"));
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
    // Nominal `&fold-step<A, R>` proves continue (`A`) and stop (`R`) directly from
    // the callback's return type, without needing syntactic tail inspection.
    if let Some((cb_acc, cb_ret)) = ret.extract_fold_step_inners() {
      let acc_ok = !cb_acc.contains_dynamic()
        && (env.is_subtype(&cb_acc, &eff_cb.arg_types[0], ns)
          || (eff_cb.arg_types[0].contains_never() && env.is_subtype(&eff_cb.arg_types[0], &cb_acc, ns)));
      if !acc_ok {
        self.check_subtype(&cb_acc, &eff_cb.arg_types[0], || {
          let (eb, ab) = (eff_cb.arg_types[0].to_brief_string(), cb_acc.to_brief_string());
          format!("{label} `&fold-step` :continue payload expects `{eb}`, got `{ab}`")
        });
      }
      let res_ty = env.join_types(default_ty, &cb_ret, ns).unwrap_or_else(|| Arc::new(Ty::Dynamic));
      let ret_ok = !cb_ret.contains_dynamic() && !res_ty.contains_dynamic() && !eff_cb.is_async_invocation();
      if !ret_ok && !cb_ret.contains_dynamic() {
        self.check_subtype(&cb_ret, default_ty, || {
          let (eb, ab) = (default_ty.to_brief_string(), cb_ret.to_brief_string());
          format!("{label} `&fold-step` :stop payload expects `{eb}`, got `{ab}`")
        });
      }
      return Some(if acc_ok && ret_ok { res_ty } else { Arc::new(Ty::Dynamic) });
    }
    if !matches!(ret.as_ref(), Ty::Never) && !ret.is_any_enum_family() && env.resolve_enum(ret, ns).is_none() {
      self.expect_type(&format!("{label} reducer return"), ret, "enum (`&fold-step` or `:: bool acc`)");
    }
    let proven = !res_ty.contains_dynamic()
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
    let lit_idx = raw_args.and_then(|a| a.get(1)).and_then(TypedExpr::as_non_negative_int_literal);
    if lit_idx == Some(0) {
      if is_assoc {
        self.check_subtype_desc(&arg_tys[2], &Ty::Tag, &format!("`{op}` at index 0"));
        return Some(e_arg.clone());
      }
      return Some(
        raw_args
          .and_then(|a| a.first())
          .map_or_else(|| Arc::new(Ty::Tag), TypedExpr::enum_tag_slot_type),
      );
    }
    let cant_synth = |this: &mut Self| {
      let eb = e_arg.to_brief_string();
      this.fail(
        ErrKind::InvalidEnumOp,
        format!("`{op}` on `{eb}` cannot statically synthesize a closed slot type without `match`"),
      )
    };
    let Some((ed, ta)) = resolved else {
      return if is_assoc { Some(e_arg.clone()) } else { cant_synth(self) };
    };
    let is_anon = Ty::is_anonymous_enum_def(&ed);
    if is_assoc && is_anon {
      return Some(e_arg.clone());
    }
    if !is_assoc || lit_idx.is_some() {
      let Some(ss) = ed.nth_payload_slot_types(&ta, lit_idx) else {
        return cant_synth(self);
      };
      if let Some(k) = lit_idx
        && ss.is_empty()
      {
        return self.fail(
          ErrKind::InvalidEnumOp,
          format!("`{op}` index {k} is out of range for enum `{}`", ed.name()),
        );
      }
      if !is_assoc {
        return self.join_homogeneous_elements(label, &ss);
      }
      if let Some(k) = lit_idx {
        if !ss.iter().all(|st| self.env.is_subtype(&arg_tys[2], st, self.ns)) {
          let (ab, en) = (arg_tys[2].to_brief_string(), ed.name());
          self.type_err(format!("`{op}` payload `{ab}` is incompatible with slot #{} of `{en}`", k - 1));
        }
        return Some(e_arg.clone());
      }
    }
    let subst = build_type_var_subst(ed.generics(), &ta);
    let all = ed.payload_types_at_slot(None, &subst);
    if !all.is_empty()
      && !self.env.is_subtype(&arg_tys[2], &Ty::Tag, self.ns)
      && !all.iter().all(|st| self.env.is_subtype(&arg_tys[2], st, self.ns))
    {
      let (ab, en) = (arg_tys[2].to_brief_string(), ed.name());
      self.type_err(format!("`{op}` payload `{ab}` is incompatible with `{en}`"));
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
    let arg_tys: &[Arc<Ty>] = if proc == CalcitProc::NativeListFoldl
      && let Some(coll) = arg_tys.first()
      && let u_coll = env.unfold_type_alias(coll, ns)
      && matches!(u_coll.as_ref(), Ty::Map(_, _) | Ty::Set(_) | Ty::Tuple(_))
      && let Some(elem) = u_coll.collection_fold_item_type()
    {
      foldl_norm = prepend_ty(&Arc::new(Ty::List(elem)), &arg_tys[1..]);
      &foldl_norm
    } else {
      arg_tys
    };

    match proc {
      CalcitProc::List | CalcitProc::Set => {
        let elem = self.join_homogeneous_elements(label, arg_tys)?;
        return Some(Arc::new(if proc == CalcitProc::List { Ty::List(elem) } else { Ty::Set(elem) }));
      }
      CalcitProc::AtomDeref => match env.unfold_type_alias(arg_tys.first()?, ns).as_ref() {
        Ty::Ref(inner, _) => return Some(inner.clone()),
        _ => return self.fail_expect_type("`deref` (`@`)", &arg_tys[0], "`Ref<T>`"),
      },
      CalcitProc::Ref => {
        let first = arg_tys.first()?;
        if let Ty::Ref(exp, _) = env.unfold_type_alias(hint, ns).as_ref()
          && !exp.contains_dynamic()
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
              return match Ty::validate_tuple_literal_index(*n, items.len()) {
                Ok(idx) => Some(items[idx].clone()),
                Err(crate::calcit::type_annotation::TupleLiteralIndexError::OutOfBounds) => {
                  self.fail_type(format!("`&list:nth` tuple index {n} out of bounds (len {})", items.len()))
                }
                Err(crate::calcit::type_annotation::TupleLiteralIndexError::NotNonNegativeInt) => {
                  self.fail_type(format!("`&list:nth` tuple index `{n}` must be a non-negative integer"))
                }
              };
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
        let key_ok = (self.allow_decode_dyn && matches!(k_ty.as_ref(), Ty::Dynamic | Ty::Never))
          || (matches!(k_ty.as_ref(), Ty::Never) && !key_arg.contains_dynamic())
          || env.is_subtype(key_arg, k_ty, ns);
        if !key_ok {
          self.expect_ty(ErrKind::TypeMismatch, "`&map:get` key", key_arg, k_ty);
        }
        return Some(Ty::core_option_type(v_ty.clone()));
      }
      CalcitProc::NativeMapAssoc => {
        if !CalcitProc::map_assoc_arity_ok(arg_tys.len()) {
          let extra = arg_tys.len().saturating_sub(1);
          return self.fail_arity(format!("`&map:assoc` expects key/value pairs after map, got {extra} extra arg(s)"));
        }
        let u_map = env.unfold_type_alias(arg_tys.first()?, ns);
        let Ty::Map(k_ty, v_ty) = u_map.as_ref() else {
          return self.fail_expect_type("`&map:assoc`", &arg_tys[0], "`Map<K, V>`");
        };
        for (pair_idx, pair) in arg_tys[1..].as_chunks::<2>().0.iter().enumerate() {
          let k_pos = 1 + pair_idx * 2;
          let v_pos = k_pos + 1;
          let key_ok = (self.allow_decode_dyn && matches!(k_ty.as_ref(), Ty::Dynamic | Ty::Never))
            || (matches!(k_ty.as_ref(), Ty::Never) && !pair[0].contains_dynamic())
            || env.is_subtype(&pair[0], k_ty, ns);
          if !key_ok {
            self.expect_ty(ErrKind::TypeMismatch, &format!("`&map:assoc` arg {k_pos} key"), &pair[0], k_ty);
          }
          let val_ok = (self.allow_decode_dyn && matches!(v_ty.as_ref(), Ty::Dynamic | Ty::Never))
            || (matches!(v_ty.as_ref(), Ty::Never) && !pair[1].contains_dynamic())
            || env.is_subtype(&pair[1], v_ty, ns);
          if !val_ok {
            self.expect_ty(ErrKind::TypeMismatch, &format!("`&map:assoc` arg {v_pos} value"), &pair[1], v_ty);
          }
        }
        let hint_ok = matches!(env.unfold_type_alias(hint, ns).as_ref(), Ty::Map(k, v) if self.allow_decode_dyn || (!k.contains_dynamic() && !v.contains_dynamic()));
        return Some(if hint_ok { hint.clone() } else { arg_tys[0].clone() });
      }
      CalcitProc::NativeBufListNew => {
        if !arg_tys.is_empty() {
          return self.fail_arity(format!("`&buf-list:new` expects 0 arguments, got {}", arg_tys.len()));
        }
        if let Ty::BufList(exp) = env.unfold_type_alias(hint, ns).as_ref()
          && (self.allow_decode_dyn || !exp.contains_dynamic())
        {
          return Some(hint.clone());
        }
        return Some(Arc::new(Ty::BufList(Arc::new(Ty::Never))));
      }
      CalcitProc::NativeBufListToList => {
        let buf_arg = arg_tys.first()?;
        let u_buf = env.unfold_type_alias(buf_arg, ns);
        let Ty::BufList(elem) = u_buf.as_ref() else {
          return self.fail_expect_type("`&buf-list:to-list`", buf_arg, "`BufList<T>`");
        };
        return Some(Arc::new(Ty::List(elem.clone())));
      }
      CalcitProc::NativeStructDefinition => {
        return env
          .resolve_struct(arg_tys.first()?, ns)
          .map(|(sd, _)| Ty::core_option_type(Arc::new(Ty::StructDef(sd))))
          .or_else(|| self.fail_expect_type("`&struct:definition`", &arg_tys[0], "nominal struct"));
      }
      CalcitProc::NativeStructToMap => {
        let a = arg_tys.first()?;
        if !a.is_any_struct_family() && env.resolve_struct(a, ns).is_none() {
          return self.fail_expect_type("`&struct:to-map`", a, "struct");
        }
        if matches!(env.unfold_type_alias(hint, ns).as_ref(), Ty::Map(k, v) if matches!(k.as_ref(), Ty::Tag) && (self.allow_decode_dyn || !v.contains_dynamic()))
        {
          return Some(hint.clone());
        }
      }
      CalcitProc::NativeStructAssoc
      | CalcitProc::NativeStructWith
      | CalcitProc::NativeStructWithAt
      | CalcitProc::NativeStructTryWith => {
        if proc.struct_update_arity_ok(arg_tys.len()) != Some(true) {
          return self.fail_arity(format!(
            "`{}` expects valid field update arguments, got {}",
            proc.as_ref(),
            arg_tys.len()
          ));
        }
        return Some(if proc == CalcitProc::NativeStructTryWith {
          Ty::core_result_type(arg_tys[0].clone(), Arc::new(Ty::String))
        } else {
          arg_tys[0].clone()
        });
      }
      CalcitProc::NativeEnumDefinition => {
        if let Some((ed, _)) = env.resolve_enum(&env.unfold_type_alias(arg_tys.first()?, ns), ns) {
          return Some(Ty::core_option_type(Arc::new(Ty::EnumDef(ed))));
        }
      }
      CalcitProc::NativeEnum => return Some(Ty::anonymous_enum_type()),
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
        if !self.allow_decode_dyn && arg_tys.iter().any(|t| t.contains_dynamic()) {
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
        return crate::calcit::type_annotation::synthesize_fs_read_dir_type_from_prototypes(&p0, &p1, |ty, owner_ns| {
          env.qualify_type_refs_in_ns(ty, owner_ns)
        })
        .or_else(|| self.fail_type(format!("{label} expects `(Result, FsPath, ...)` prototypes")));
      }
      CalcitProc::Raise | CalcitProc::Unreachable | CalcitProc::NativeUnreachable => return Some(Arc::new(Ty::Never)),
      _ => {}
    }

    if let Some(cs) = CORE_STDLIB_INDEX.schemas.get(&(Arc::from(CORE_NS), Arc::from(proc.as_ref())))
      && let Some(fn_sig) = cs.resolve_to_fn()
    {
      let ret = self.check_fn_signature_call(&fn_sig, proc.arity(), true, arg_tys, hint, label)?;
      if matches!(proc, CalcitProc::NativeAdd | CalcitProc::NativeMinus | CalcitProc::NativeMultiply)
        && let Some(refined) = infer_lint_closed_numeric_arithmetic(
          env,
          ns,
          raw_args,
          arg_tys,
          proc == CalcitProc::NativeMinus && arg_tys.len() == 1,
          false,
        )
      {
        return Some(refined);
      }
      return Some(ret);
    }
    self.fail(
      ErrKind::UnresolvedGlobal,
      format!("{label} has no static signature available in Typed Core"),
    )
  }
}

pub(super) fn infer_lint_closed_numeric_arithmetic(
  env: &CoreLintEnv<'_>,
  ns: &str,
  raw_args: Option<&[TypedExpr]>,
  arg_tys: &[Arc<Ty>],
  disallow_unsigned: bool,
  extra_one: bool,
) -> Option<Arc<Ty>> {
  let unfolded: Vec<Arc<Ty>> = arg_tys.iter().map(|ty| env.unfold_type_alias(ty, ns)).collect();
  let ops = unfolded
    .iter()
    .enumerate()
    .map(|(idx, ty)| {
      if matches!(ty.as_ref(), Ty::Number)
        && let Some(Kind::Literal(TypedLiteral::Number(n))) = raw_args.and_then(|rs| rs.get(idx)).map(|e| &e.kind)
      {
        crate::calcit::type_annotation::ClosedNumericOperand::Literal(*n)
      } else {
        crate::calcit::type_annotation::ClosedNumericOperand::Typed(ty.as_ref())
      }
    })
    .chain(extra_one.then_some(crate::calcit::type_annotation::ClosedNumericOperand::Literal(1.0)));
  crate::calcit::CalcitNumericRefinement::infer_closed_arithmetic(ops, disallow_unsigned)
    .map(|refinement| Arc::new(Ty::Numeric(refinement)))
}
