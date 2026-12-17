//! Method dispatch resolution and polymorphic/multi-case function signature call checking.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::calcit::{CORE_NS, CalcitFnTypeAnnotation, CalcitGenericBound, CalcitTrait, CalcitTypeAnnotation as Ty, FnOpenReason};

use super::CoreLintErrorKind as ErrKind;
use super::calls::CallLintArgs;
use super::defs::Linter;
use super::generics::{bind_generic_vars, freshen_fn_generics, insert_type_var_binding, instantiate_poly_fn_against, lookup_binding};
use super::stdlib::CORE_STDLIB_INDEX;
use super::subtype::{builtin_primitive_traits, contains_dynamic_type, primitive_methods_symbol, specialize_trait_method_sig};

pub(super) fn prepend_receiver(recv_ty: &Arc<Ty>, arg_tys: &[Arc<Ty>]) -> Vec<Arc<Ty>> {
  std::iter::once(recv_ty.clone()).chain(arg_tys.iter().cloned()).collect()
}

fn expected_arg_template(fn_sig: &CalcitFnTypeAnnotation, idx: usize) -> Option<&Arc<Ty>> {
  fn_sig.arg_types.get(idx).or(fn_sig.rest_type.as_ref())
}

pub(super) fn unsolved_generic_names(generics: &[Arc<str>], bindings: &HashMap<Arc<str>, Arc<Ty>>) -> HashSet<String> {
  generics
    .iter()
    .filter(|g| lookup_binding(bindings, g).is_none())
    .map(|g| Ty::canonical_type_var_name(g).to_owned())
    .collect()
}

fn subst_with_bounds(ty: &Arc<Ty>, bindings: &HashMap<Arc<str>, Arc<Ty>>, bounds: &[CalcitGenericBound]) -> Arc<Ty> {
  if bindings.is_empty() {
    ty.clone()
  } else {
    ty.substitute_type_vars_with_where_bounds(bindings, bounds)
  }
}

fn generalize_returned_fn(
  ret_ty: Arc<Ty>,
  fn_sig: &CalcitFnTypeAnnotation,
  bindings: &HashMap<Arc<str>, Arc<Ty>>,
  phase1_unsolved: &HashSet<String>,
) -> Arc<Ty> {
  if !matches!(ret_ty.as_ref(), Ty::Fn(rf) if rf.generics.is_empty()) {
    return ret_ty;
  }
  let (mut used, mut raw_gen) = (HashSet::new(), Vec::new());
  ret_ty.walk_components(&mut |node| {
    if let Ty::TypeVar(v) = node {
      let bare = Ty::canonical_type_var_name(v);
      let is_gen = bare.starts_with("#cb")
        || bare.starts_with("#hint_gen_")
        || (bare.starts_with("#callee_gen_") && phase1_unsolved.contains(bare));
      if is_gen {
        let arc: Arc<str> = Arc::from(bare);
        if !raw_gen.contains(&arc) {
          raw_gen.push(arc);
        }
      } else {
        used.insert(bare.to_owned());
      }
    }
    true
  });
  if raw_gen.is_empty() {
    return ret_ty;
  }
  let (mut alpha_map, mut clean_gens, mut gen_bounds) = (HashMap::new(), Vec::with_capacity(raw_gen.len()), Vec::new());
  for (idx, raw_v) in raw_gen.into_iter().enumerate() {
    let bare = Ty::canonical_type_var_name(&raw_v);
    let pref = ["#callee_gen_", "#hint_gen_", "#cb"]
      .iter()
      .find_map(|p| bare.strip_prefix(p).and_then(|s| s.split_once('_')).map(|(_, o)| o))
      .unwrap_or(bare);
    let chosen = if !pref.starts_with('#') && !used.contains(pref) {
      pref.to_owned()
    } else {
      (idx..)
        .map(|n| format!("__gen_{n}"))
        .find(|c| !used.contains(c))
        .expect("unbounded")
    };
    used.insert(chosen.clone());
    let chosen_arc: Arc<str> = Arc::from(chosen.as_str());
    if chosen != bare {
      insert_type_var_binding(&mut alpha_map, &raw_v, Arc::new(Ty::TypeVar(chosen_arc.clone())));
    }
    for b in fn_sig.where_bounds.iter() {
      let bname = Ty::canonical_type_var_name(&b.name);
      let hit = match bindings.get(bname).map(Arc::as_ref) {
        Some(Ty::TypeVar(v)) => Ty::canonical_type_var_name(v) == bare,
        Some(_) => false,
        None => bname == bare,
      };
      if hit {
        gen_bounds.push(CalcitGenericBound {
          name: chosen_arc.clone(),
          traits: b.traits.clone(),
        });
      }
    }
    clean_gens.push(chosen_arc);
  }
  let renamed = if alpha_map.is_empty() {
    ret_ty
  } else {
    ret_ty.substitute_type_vars(&alpha_map)
  };
  let Ty::Fn(rf) = renamed.as_ref() else { return renamed };
  let mut poly = rf.as_ref().clone();
  poly.generics = Arc::new(clean_gens);
  Arc::make_mut(&mut poly.where_bounds).extend(gen_bounds);
  Arc::new(Ty::Fn(Arc::new(poly)))
}

impl Linter<'_, '_> {
  #[allow(clippy::too_many_arguments)]
  pub(super) fn verify_specialized_trait_method_call(
    &mut self,
    method_sig: &CalcitFnTypeAnnotation,
    recv_ty: &Arc<Ty>,
    arg_tys: &[Arc<Ty>],
    hint: &Arc<Ty>,
    pin_recv: bool,
    allow_open: bool,
    label: &str,
  ) -> Option<Arc<Ty>> {
    let full_args = prepend_receiver(recv_ty, arg_tys);
    let mut spec = specialize_trait_method_sig(method_sig, recv_ty);
    if pin_recv && !spec.arg_types.is_empty() {
      spec.arg_types[0] = recv_ty.clone();
    }
    self.check_fn_signature_call(&spec, None, allow_open, &full_args, hint, label)
  }

  pub(super) fn verify_method_call(&mut self, recv_ty: &Arc<Ty>, method: &str, arg_tys: &[Arc<Ty>], hint: &Arc<Ty>) -> Option<Arc<Ty>> {
    let (env, ns) = (self.env, self.ns);
    let clean = method.trim_start_matches(['.', ':']);
    let label = format!("method call `.{clean}`");
    let unfolded = env.unfold_type_alias(recv_ty, ns);
    let full_args = prepend_receiver(recv_ty, arg_tys);

    // 1. Trait object / trait value / external-object trait / bounded type variable dispatch.
    let traits: Vec<Arc<CalcitTrait>> = match unfolded.as_ref() {
      Ty::DynTrait(t) => vec![t.clone()],
      Ty::TraitSet(ts) => ts.as_ref().clone(),
      Ty::TypeVar(v) => self
        .type_var_bounds
        .get(Ty::canonical_type_var_name(v))
        .or_else(|| self.type_var_bounds.get(v))
        .cloned()
        .unwrap_or_default(),
      _ => env.resolve_trait(&unfolded, ns).into_iter().collect(),
    };
    for t in &traits {
      let resolved_t = if t.methods.is_empty() && t.requires.is_empty() {
        env.lookup_trait_by_name(t.definition_ref.as_deref().unwrap_or_else(|| t.name.ref_str()), ns)
      } else {
        None
      };
      let effective_t = resolved_t.as_deref().unwrap_or_else(|| t.as_ref());
      if let Some(m_ty) = effective_t.lookup_method_type(clean)
        && let Some(sig) = env.resolve_to_fn(&m_ty, ns)
      {
        return self.verify_specialized_trait_method_call(&sig, recv_ty, arg_tys, hint, true, false, &label);
      }
    }

    // 2. Nominal `Struct` / `Enum` attached impls and program `ImplDef`s.
    let s_target = env.resolve_struct(&unfolded, ns).map(|(s, _)| s);
    let e_target = s_target
      .is_none()
      .then(|| env.resolve_enum(&unfolded, ns).map(|(e, _)| e))
      .flatten();
    if s_target.is_some() || e_target.is_some() {
      let attached = s_target
        .as_ref()
        .map(|s| s.impls.as_slice())
        .unwrap_or_else(|| e_target.as_ref().unwrap().impls());
      for imp in attached {
        if let Some(origin) = imp.origin()
          && let Some(m_ty) = origin.lookup_method_type(clean)
          && let Some(sig) = env.resolve_to_fn(&m_ty, ns)
        {
          return self.verify_specialized_trait_method_call(&sig, recv_ty, arg_tys, hint, false, false, &label);
        }
      }
      for (imp_ns, imp_def) in &env.impls {
        for (m_tag, m_expr) in &imp_def.methods {
          if m_tag.ref_str() == clean
            && let Some(sig) = env.resolve_to_fn(&m_expr.ty, imp_ns)
            && sig
              .arg_types
              .first()
              .is_some_and(|p| env.impl_method_matches_nominal(imp_ns, p, s_target.as_ref(), e_target.as_ref()))
          {
            return self.check_fn_signature_call(&sig, None, false, &full_args, hint, &label);
          }
        }
      }
      if let Some(ed) = &e_target
        && let Some(prefix) = match ed.definition_ref().map(AsRef::as_ref) {
          Some("calcit.core/Option") => Some("option"),
          Some("calcit.core/Result") => Some("result"),
          _ => None,
        }
      {
        let helper = format!("{prefix}:{clean}");
        if CORE_STDLIB_INDEX
          .schemas
          .contains_key(&(Arc::from(CORE_NS), Arc::from(helper.as_str())))
        {
          let empty = HashMap::new();
          return self.verify_direct_call(CORE_NS, &helper, CallLintArgs::new(None, &full_args, &empty), hint, &label);
        }
      }
    }
    let is_fs_path = s_target
      .as_ref()
      .is_some_and(|sd| sd.definition_ref.as_deref() == Some("calcit.core/FsPath"))
      || (s_target.is_none()
        && e_target.is_none()
        && matches!(unfolded.as_ref(), Ty::TypeRef(name, _) if name.as_ref() == "calcit.core/FsPath"));
    if is_fs_path
      && let Some(ct) = CORE_STDLIB_INDEX.traits.get("calcit.core/FsPathOps")
      && let Some(m_ty) = ct.lookup_method_type(clean)
      && let Some(sig) = env.resolve_to_fn(&m_ty, CORE_NS)
    {
      return self.verify_specialized_trait_method_call(&sig, recv_ty, arg_tys, hint, false, false, &label);
    }

    // 3. Built-in primitive & collection methods from `core_snapshot`.
    if clean == "update" && arg_tys.len() == 2 {
      let cb = env
        .resolve_to_fn(&arg_tys[1], ns)
        .or_else(|| self.fail_expect_type("`update`", &arg_tys[1], "unary callback `Fn`"))?;
      let ar = cb.call_arity();
      let ok = self.check_arity("`update` callback", 1, ar.min, ar.max) && (self.allow_decode_dyn || !contains_dynamic_type(hint));
      return ok.then(|| hint.clone());
    }
    if matches!(unfolded.as_ref(), Ty::Tuple(_)) {
      if clean == "empty?" && arg_tys.is_empty() {
        return Some(Arc::new(Ty::Bool));
      }
      if clean == "includes?" && arg_tys.len() == 1 {
        if !self.allow_decode_dyn && (contains_dynamic_type(recv_ty) || contains_dynamic_type(&arg_tys[0])) {
          let (a, b) = (recv_ty.to_brief_string(), arg_tys[0].to_brief_string());
          self.dyn_err(format!("`includes?` compares unsealed dynamic operands `{a}` and `{b}`"));
        }
        return Some(Arc::new(Ty::Bool));
      }
    }
    if let Some(sym) = primitive_methods_symbol(&unfolded)
      && let Some((t_ns, t_def)) = CORE_STDLIB_INDEX.method_targets.get(&(sym.to_owned(), clean.to_owned()))
    {
      let empty = HashMap::new();
      return self.verify_direct_call(t_ns, t_def, CallLintArgs::new(None, &full_args, &empty), hint, &label);
    }

    // 4. Built-in core trait methods (`ToString`, `Len`, `Countable`, `Emptyable`).
    for trait_name in builtin_primitive_traits(&unfolded)
      .iter()
      .chain(Ty::BUILTIN_STRUCT_TRAIT_NAMES)
      .chain(Ty::BUILTIN_ENUM_TRAIT_NAMES)
    {
      if let Some(ct) = CORE_STDLIB_INDEX.traits.get(&format!("{CORE_NS}/{trait_name}"))
        && env.type_implements_trait(&unfolded, ct, ns, self.type_var_bounds)
        && let Some(m_ty) = ct.lookup_method_type(clean)
        && let Some(sig) = env.resolve_to_fn(&m_ty, CORE_NS)
      {
        return self.verify_specialized_trait_method_call(&sig, recv_ty, arg_tys, hint, false, true, &label);
      }
    }

    self.fail(
      ErrKind::InvalidTraitOp,
      format!("unresolved method `.{clean}` on receiver of type `{}`", recv_ty.to_brief_string()),
    )
  }

  pub(super) fn join_homogeneous_elements(&mut self, label: &str, arg_tys: &[Arc<Ty>]) -> Option<Arc<Ty>> {
    let mut acc = Arc::new(Ty::Never);
    for (idx, ty) in arg_tys.iter().enumerate() {
      match self.env.join_types(&acc, ty, self.ns) {
        Some(joined) => acc = joined,
        None => {
          let (tb, ab) = (ty.to_brief_string(), acc.to_brief_string());
          return self.fail(
            ErrKind::TypeMismatch,
            format!("{label} element #{idx} has incompatible type `{tb}` vs previous `{ab}`"),
          );
        }
      }
    }
    Some(acc)
  }

  pub(super) fn check_fn_signature_call(
    &mut self,
    fn_sig: &CalcitFnTypeAnnotation,
    override_arity: Option<crate::calcit::ProcArity>,
    allow_open: bool,
    arg_tys: &[Arc<Ty>],
    hint: &Arc<Ty>,
    label: &str,
  ) -> Option<Arc<Ty>> {
    if !fn_sig.cases.is_empty() {
      let mut try_sig = |sig: &CalcitFnTypeAnnotation, arity| {
        let mut trial = Vec::new();
        let ret = self
          .with_errors(&mut trial)
          .check_single_fn_case(sig, arity, allow_open, arg_tys, hint, label);
        ret.filter(|r| trial.is_empty() && (!contains_dynamic_type(r) || self.allow_decode_dyn))
      };
      if let Some(ret) = fn_sig.cases.iter().find_map(|c| try_sig(c, None)) {
        return Some(ret);
      }
      if fn_sig.open_reason.0.is_none()
        && !contains_dynamic_type(&fn_sig.return_type)
        && let Some(ret) = try_sig(fn_sig, override_arity)
      {
        return Some(ret);
      }
      let rendered = arg_tys.iter().map(|t| t.to_brief_string()).collect::<Vec<_>>().join(", ");
      return self.fail(
        ErrKind::TypeMismatch,
        format!("{label} arguments ({rendered}) did not match any typed overload case"),
      );
    }
    self.check_single_fn_case(fn_sig, override_arity, allow_open, arg_tys, hint, label)
  }

  pub(super) fn check_single_fn_case(
    &mut self,
    fn_sig: &CalcitFnTypeAnnotation,
    override_arity: Option<crate::calcit::ProcArity>,
    allow_open: bool,
    arg_tys: &[Arc<Ty>],
    hint: &Arc<Ty>,
    label: &str,
  ) -> Option<Arc<Ty>> {
    let arity = override_arity.unwrap_or_else(|| fn_sig.call_arity());
    if !self.check_arity(label, arg_tys.len(), arity.min, arity.max) {
      return None;
    }
    let (env, ns, ctx) = (self.env, self.ns, self.ctx);
    let freshened = (!fn_sig.generics.is_empty()).then(|| freshen_fn_generics(fn_sig, "#callee_gen_", true, true).0);
    let fn_sig = freshened.as_ref().unwrap_or(fn_sig);
    let generics = fn_sig.generics.as_slice();
    let mut bindings: HashMap<Arc<str>, Arc<Ty>> = HashMap::new();

    let is_deferred = |a: &Arc<Ty>, tmpl: &Arc<Ty>| {
      !generics.is_empty()
        && env.resolve_to_fn(tmpl, ns).is_some()
        && matches!(env.unfold_type_alias(a, ns).as_ref(), Ty::Fn(s) if !s.generics.is_empty())
    };
    let ret_hint = if let Some(rf) = env.resolve_to_fn(hint, ns)
      && !rf.generics.is_empty()
    {
      let (mut stripped, _) = freshen_fn_generics(&rf, "#hint_gen_", true, true);
      stripped.generics = Arc::new(vec![]);
      Arc::new(Ty::Fn(Arc::new(stripped)))
    } else {
      hint.clone()
    };
    let bind_ret = |b: &mut HashMap<Arc<str>, Arc<Ty>>| {
      !generics.is_empty()
        && !contains_dynamic_type(&ret_hint)
        && bind_generic_vars(env, &fn_sig.return_type, &ret_hint, generics, b, ns)
    };
    let conflict_msg = |idx: usize, actual: &Ty, tmpl: &Ty| {
      let (ab, tb) = (actual.to_brief_string(), tmpl.to_brief_string());
      format!("{label} argument #{idx} (`{ab}`) conflicts with generic parameter binding in `{tb}`")
    };

    // Phase 1: bind callee generics from monomorphic arguments.
    for (idx, actual) in arg_tys.iter().enumerate() {
      let Some(tmpl) = expected_arg_template(fn_sig, idx) else { break };
      if is_deferred(actual, tmpl) || bind_generic_vars(env, tmpl, actual, generics, &mut bindings, ns) {
        continue;
      }
      let mut trial = bindings.clone();
      if bind_ret(&mut trial) && bind_generic_vars(env, tmpl, actual, generics, &mut trial, ns) {
        bindings = trial;
      } else {
        self.type_err(conflict_msg(idx, actual, tmpl));
      }
    }
    let phase1_unsolved = unsolved_generic_names(generics, &bindings);

    let inst_deferred = |idx: usize, actual: &Arc<Ty>, tmpl: &Arc<Ty>, cur: &HashMap<Arc<str>, Arc<Ty>>, with_b: bool, sk: bool| {
      let part = if with_b {
        subst_with_bounds(tmpl, cur, &fn_sig.where_bounds)
      } else {
        tmpl.substitute_type_vars(cur)
      };
      let (ps, es) = (env.resolve_to_fn(actual, ns)?, env.resolve_to_fn(&part, ns)?);
      instantiate_poly_fn_against(ctx, &ps, &es, &unsolved_generic_names(generics, cur), idx, sk).map(|s| Arc::new(Ty::Fn(Arc::new(s))))
    };

    // Phase 2: iterate polymorphic callback instantiation to a fixed point.
    let mut ret_applied = false;
    for sk in [false, true] {
      for _ in 0..arg_tys.len().saturating_add(3) {
        let prev = bindings.clone();
        for (idx, actual) in arg_tys.iter().enumerate() {
          let Some(tmpl) = expected_arg_template(fn_sig, idx) else { break };
          if is_deferred(actual, tmpl)
            && let Some(inst) = inst_deferred(idx, actual, tmpl, &bindings, true, sk)
          {
            let _ = bind_generic_vars(env, tmpl, &inst, generics, &mut bindings, ns);
          }
        }
        if !ret_applied {
          ret_applied = true;
          let _ = bind_ret(&mut bindings);
        }
        if bindings == prev {
          break;
        }
      }
    }
    let _ = bind_ret(&mut bindings);

    let decode_open = self.js_target_mode && fn_sig.open_reason.0 == Some(FnOpenReason::Decode);
    for (idx, actual) in arg_tys.iter().enumerate() {
      let Some(tmpl) = expected_arg_template(fn_sig, idx) else { break };
      if is_deferred(actual, tmpl)
        && let Some(inst) = inst_deferred(idx, actual, tmpl, &bindings, false, true)
        && !bind_generic_vars(env, tmpl, &inst, generics, &mut bindings.clone(), ns)
      {
        self.type_err(conflict_msg(idx, actual, tmpl));
      }
      let exp_ty = subst_with_bounds(tmpl, &bindings, &fn_sig.where_bounds);
      if ((allow_open || self.allow_decode_dyn || decode_open) && matches!(exp_ty.as_ref(), Ty::Dynamic))
        || (allow_open && matches!(exp_ty.as_ref(), Ty::DynFn) && matches!(actual.as_ref(), Ty::Fn(_)))
      {
        continue;
      }
      self.check_subtype_desc(actual, &exp_ty, &format!("{label} argument #{idx}"));
    }

    self.check_where_bounds(&fn_sig.where_bounds, &bindings, label);
    let ret_ty = subst_with_bounds(&fn_sig.return_type, &bindings, &fn_sig.where_bounds);
    Some(if !generics.is_empty() {
      generalize_returned_fn(ret_ty, fn_sig, &bindings, &phase1_unsolved)
    } else {
      ret_ty
    })
  }
}
