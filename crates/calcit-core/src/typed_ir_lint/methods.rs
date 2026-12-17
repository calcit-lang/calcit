//! Method dispatch resolution and polymorphic/multi-case function signature call checking.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::calcit::{
  CORE_NS, CalcitEnumDef, CalcitFnTypeAnnotation, CalcitGenericBound, CalcitStructDef, CalcitTrait, CalcitTypeAnnotation as Ty,
  FnOpenReason,
};

use super::CoreLintError;
use super::calls::{CallLintArgs, verify_direct_call};
use super::defs::FnVerifyCtx;
use super::generics::{
  bind_generic_vars, check_where_bounds, freshen_fn_generics, insert_type_var_binding, instantiate_poly_fn_against,
};
use super::stdlib::CORE_STDLIB_INDEX;
use super::subtype::{
  builtin_primitive_traits, canonical_type_var_name, contains_dynamic_type, primitive_methods_symbol, specialize_trait_method_sig,
};

pub(super) fn prepend_receiver(recv_ty: &Arc<Ty>, arg_tys: &[Arc<Ty>]) -> Vec<Arc<Ty>> {
  std::iter::once(recv_ty.clone()).chain(arg_tys.iter().cloned()).collect()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn verify_specialized_trait_method_call(
  ctx: &FnVerifyCtx<'_, '_>,
  method_sig: &CalcitFnTypeAnnotation,
  recv_ty: &Arc<Ty>,
  arg_tys: &[Arc<Ty>],
  expected_ret_hint: &Arc<Ty>,
  pin_receiver_slot: bool,
  allow_stdlib_open_params: bool,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<Ty>> {
  let full_args = prepend_receiver(recv_ty, arg_tys);
  let mut spec = specialize_trait_method_sig(method_sig, recv_ty);
  if pin_receiver_slot && !spec.arg_types.is_empty() {
    spec.arg_types[0] = recv_ty.clone();
  }
  check_fn_signature_call(
    ctx,
    &spec,
    None,
    allow_stdlib_open_params,
    &full_args,
    expected_ret_hint,
    label,
    errors,
  )
}

fn expected_arg_template(fn_sig: &CalcitFnTypeAnnotation, idx: usize) -> Option<&Arc<Ty>> {
  fn_sig.arg_types.get(idx).or(fn_sig.rest_type.as_ref())
}

pub(super) fn unsolved_generic_names(generics: &[Arc<str>], bindings: &HashMap<Arc<str>, Arc<Ty>>) -> HashSet<String> {
  generics
    .iter()
    .map(|g| canonical_type_var_name(g).to_owned())
    .filter(|b| !bindings.contains_key(b.as_str()) && !bindings.contains_key(format!("'{b}").as_str()))
    .collect()
}

pub(super) fn verify_method_call(
  ctx: &FnVerifyCtx<'_, '_>,
  recv_ty: &Arc<Ty>,
  method: &str,
  arg_tys: &[Arc<Ty>],
  expected_ret_hint: &Arc<Ty>,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<Ty>> {
  let clean = method.trim_start_matches('.').trim_start_matches(':');
  let label = format!("method call `.{clean}`");
  let unfolded = ctx.env.unfold_type_alias(recv_ty, ctx.ns);
  let call_direct = |t_ns: &str, t_def: &str, errs: &mut Vec<CoreLintError>| {
    let (full, empty) = (prepend_receiver(recv_ty, arg_tys), HashMap::new());
    verify_direct_call(
      ctx,
      t_ns,
      t_def,
      CallLintArgs::new(None, &full, &empty),
      expected_ret_hint,
      &label,
      errs,
    )
  };

  // 1. Trait object / trait value / external-object trait / bounded type variable dispatch.
  let traits: Vec<Arc<CalcitTrait>> = match unfolded.as_ref() {
    Ty::DynTrait(t) => vec![t.clone()],
    Ty::TraitSet(ts) => ts.as_ref().clone(),
    Ty::TypeVar(v) => ctx
      .type_var_bounds
      .get(canonical_type_var_name(v))
      .or_else(|| ctx.type_var_bounds.get(v))
      .cloned()
      .unwrap_or_default(),
    _ => ctx.env.resolve_trait(&unfolded, ctx.ns).into_iter().collect(),
  };
  for t in &traits {
    let resolved_t = if t.methods.is_empty() && t.requires.is_empty() {
      let key = t.definition_ref.as_deref().unwrap_or_else(|| t.name.ref_str());
      ctx.env.lookup_trait_by_name(key, ctx.ns)
    } else {
      None
    };
    let effective_t = resolved_t.as_deref().unwrap_or_else(|| t.as_ref());
    if let Some(m_ty) = lookup_trait_method_type(effective_t, clean)
      && let Some(sig) = ctx.env.resolve_to_fn(&m_ty, ctx.ns)
    {
      return verify_specialized_trait_method_call(ctx, &sig, recv_ty, arg_tys, expected_ret_hint, true, false, &label, errors);
    }
  }

  // 2. Nominal `Struct` / `Enum` attached impls and program `ImplDef`s.
  let nominal = ctx
    .env
    .resolve_struct(&unfolded, ctx.ns)
    .map(|(s, _)| NominalTarget::Struct(s))
    .or_else(|| ctx.env.resolve_enum(&unfolded, ctx.ns).map(|(e, _)| NominalTarget::Enum(e)));
  if let Some(target) = nominal {
    if let Some(ret) = try_resolve_nominal_impl_method(ctx, &target, recv_ty, clean, arg_tys, expected_ret_hint, &label, errors) {
      return Some(ret);
    }
    if let NominalTarget::Enum(ed) = &target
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
        return call_direct(CORE_NS, &helper, errors);
      }
    }
    if let NominalTarget::Struct(sd) = &target
      && sd.definition_ref.as_deref() == Some("calcit.core/FsPath")
      && let Some(ct) = CORE_STDLIB_INDEX.traits.get("calcit.core/FsPathOps")
      && let Some(m_ty) = lookup_trait_method_type(ct, clean)
      && let Some(sig) = ctx.env.resolve_to_fn(&m_ty, CORE_NS)
    {
      return verify_specialized_trait_method_call(ctx, &sig, recv_ty, arg_tys, expected_ret_hint, false, false, &label, errors);
    }
  } else if matches!(unfolded.as_ref(), Ty::TypeRef(name, _) if name.as_ref() == "calcit.core/FsPath")
    && let Some(ct) = CORE_STDLIB_INDEX.traits.get("calcit.core/FsPathOps")
    && let Some(m_ty) = lookup_trait_method_type(ct, clean)
    && let Some(sig) = ctx.env.resolve_to_fn(&m_ty, CORE_NS)
  {
    return verify_specialized_trait_method_call(ctx, &sig, recv_ty, arg_tys, expected_ret_hint, false, false, &label, errors);
  }

  // 3. Built-in primitive & collection methods from `core_snapshot`.
  if matches!(unfolded.as_ref(), Ty::Tuple(_)) && clean == "empty?" && arg_tys.is_empty() {
    return Some(Arc::new(Ty::Bool));
  }
  if let Some(sym) = primitive_methods_symbol(&unfolded)
    && let Some((t_ns, t_def)) = CORE_STDLIB_INDEX.method_targets.get(&(sym.to_owned(), clean.to_owned()))
  {
    return call_direct(t_ns, t_def, errors);
  }

  // 4. Built-in core trait methods (`ToString`, `Len`, `Countable`, `Emptyable`).
  for trait_name in builtin_primitive_traits(&unfolded)
    .iter()
    .chain(Ty::BUILTIN_STRUCT_TRAIT_NAMES)
    .chain(Ty::BUILTIN_ENUM_TRAIT_NAMES)
  {
    if let Some(ct) = CORE_STDLIB_INDEX.traits.get(&format!("{CORE_NS}/{trait_name}"))
      && ctx.env.type_implements_trait(&unfolded, ct, ctx.ns, &ctx.type_var_bounds)
      && let Some(m_ty) = lookup_trait_method_type(ct, clean)
      && let Some(sig) = ctx.env.resolve_to_fn(&m_ty, CORE_NS)
    {
      return verify_specialized_trait_method_call(ctx, &sig, recv_ty, arg_tys, expected_ret_hint, false, true, &label, errors);
    }
  }

  ctx.trait_err(
    errors,
    format!("unresolved method `.{clean}` on receiver of type `{}`", recv_ty.to_brief_string()),
  );
  None
}

enum NominalTarget {
  Struct(Arc<CalcitStructDef>),
  Enum(Arc<CalcitEnumDef>),
}

#[allow(clippy::too_many_arguments)]
fn try_resolve_nominal_impl_method(
  ctx: &FnVerifyCtx<'_, '_>,
  target: &NominalTarget,
  recv_ty: &Arc<Ty>,
  clean: &str,
  arg_tys: &[Arc<Ty>],
  expected_ret_hint: &Arc<Ty>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<Ty>> {
  let (attached, t_struct, t_enum) = match target {
    NominalTarget::Struct(s) => (s.impls.as_slice(), Some(s), None),
    NominalTarget::Enum(e) => (e.impls(), None, Some(e)),
  };
  for imp in attached {
    if let Some(origin) = imp.origin()
      && let Some(m_ty) = lookup_trait_method_type(origin, clean)
      && let Some(sig) = ctx.env.resolve_to_fn(&m_ty, ctx.ns)
    {
      return verify_specialized_trait_method_call(ctx, &sig, recv_ty, arg_tys, expected_ret_hint, false, false, label, errors);
    }
  }
  let full_args = prepend_receiver(recv_ty, arg_tys);
  for (imp_ns, imp_def) in &ctx.env.impls {
    for (m_tag, m_expr) in &imp_def.methods {
      if m_tag.ref_str() == clean
        && let Some(sig) = ctx.env.resolve_to_fn(&m_expr.ty, imp_ns)
        && sig
          .arg_types
          .first()
          .is_some_and(|p| ctx.env.impl_method_matches_nominal(imp_ns, p, t_struct, t_enum))
      {
        return check_fn_signature_call(ctx, &sig, None, false, &full_args, expected_ret_hint, label, errors);
      }
    }
  }
  None
}

pub(super) fn lookup_trait_method_type(trait_def: &CalcitTrait, method_name: &str) -> Option<Arc<Ty>> {
  trait_def
    .method_index(method_name)
    .or_else(|| trait_def.method_index(&format!(".{method_name}")))
    .and_then(|idx| trait_def.method_types.get(idx).cloned())
    .or_else(|| trait_def.requires.iter().find_map(|req| lookup_trait_method_type(req, method_name)))
}

pub(super) fn join_homogeneous_elements(
  ctx: &FnVerifyCtx<'_, '_>,
  label: &str,
  arg_tys: &[Arc<Ty>],
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<Ty>> {
  let mut acc = Arc::new(Ty::Never);
  for (idx, ty) in arg_tys.iter().enumerate() {
    match ctx.env.join_types(&acc, ty, ctx.ns) {
      Some(joined) => acc = joined,
      None => {
        let (tb, ab) = (ty.to_brief_string(), acc.to_brief_string());
        ctx.type_err(
          errors,
          format!("{label} element #{idx} has incompatible type `{tb}` vs previous `{ab}`"),
        );
        return None;
      }
    }
  }
  Some(acc)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn check_fn_signature_call(
  ctx: &FnVerifyCtx<'_, '_>,
  fn_sig: &CalcitFnTypeAnnotation,
  override_arity: Option<crate::calcit::ProcArity>,
  allow_stdlib_open_params: bool,
  arg_tys: &[Arc<Ty>],
  expected_ret_hint: &Arc<Ty>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<Ty>> {
  if !fn_sig.cases.is_empty() {
    let try_sig = |sig: &CalcitFnTypeAnnotation, arity| {
      let mut trial = Vec::new();
      check_single_fn_case(
        ctx,
        sig,
        arity,
        allow_stdlib_open_params,
        arg_tys,
        expected_ret_hint,
        label,
        &mut trial,
      )
      .filter(|ret| trial.is_empty() && (!contains_dynamic_type(ret) || ctx.allow_decode_dyn))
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
    ctx.type_err(
      errors,
      format!("{label} arguments ({rendered}) did not match any typed overload case"),
    );
    return None;
  }
  check_single_fn_case(
    ctx,
    fn_sig,
    override_arity,
    allow_stdlib_open_params,
    arg_tys,
    expected_ret_hint,
    label,
    errors,
  )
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
      let bare = canonical_type_var_name(v);
      if bare.starts_with("#cb")
        || bare.starts_with("#hint_gen_")
        || (bare.starts_with("#callee_gen_") && phase1_unsolved.contains(bare))
      {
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
    let bare = canonical_type_var_name(&raw_v);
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
      let bname = canonical_type_var_name(&b.name);
      let hit = match bindings.get(bname).map(Arc::as_ref) {
        Some(Ty::TypeVar(v)) => canonical_type_var_name(v) == bare,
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

#[allow(clippy::too_many_arguments)]
pub(super) fn check_single_fn_case(
  ctx: &FnVerifyCtx<'_, '_>,
  fn_sig: &CalcitFnTypeAnnotation,
  override_arity: Option<crate::calcit::ProcArity>,
  allow_stdlib_open_params: bool,
  arg_tys: &[Arc<Ty>],
  expected_ret_hint: &Arc<Ty>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<Ty>> {
  let arity = override_arity.unwrap_or_else(|| fn_sig.call_arity());
  if !ctx.check_arity(errors, label, arg_tys.len(), arity.min, arity.max) {
    return None;
  }

  let freshened = (!fn_sig.generics.is_empty()).then(|| freshen_fn_generics(fn_sig, "#callee_gen_", true, true).0);
  let fn_sig = freshened.as_ref().unwrap_or(fn_sig);
  let generics = fn_sig.generics.as_slice();
  let mut bindings: HashMap<Arc<str>, Arc<Ty>> = HashMap::new();

  let is_deferred = |a: &Arc<Ty>, tmpl: &Arc<Ty>| {
    !generics.is_empty()
      && ctx.env.resolve_to_fn(tmpl, ctx.ns).is_some()
      && matches!(ctx.env.unfold_type_alias(a, ctx.ns).as_ref(), Ty::Fn(s) if !s.generics.is_empty())
  };
  let ret_hint = if let Some(rf) = ctx.env.resolve_to_fn(expected_ret_hint, ctx.ns)
    && !rf.generics.is_empty()
  {
    let (mut stripped, _) = freshen_fn_generics(&rf, "#hint_gen_", true, true);
    stripped.generics = Arc::new(vec![]);
    Arc::new(Ty::Fn(Arc::new(stripped)))
  } else {
    expected_ret_hint.clone()
  };
  let bind_ret = |b: &mut HashMap<Arc<str>, Arc<Ty>>| {
    !generics.is_empty()
      && !contains_dynamic_type(&ret_hint)
      && bind_generic_vars(ctx.env, &fn_sig.return_type, &ret_hint, generics, b, ctx.ns)
  };

  // Phase 1: bind callee generics from monomorphic arguments.
  for (idx, actual) in arg_tys.iter().enumerate() {
    let Some(tmpl) = expected_arg_template(fn_sig, idx) else { break };
    if is_deferred(actual, tmpl) || bind_generic_vars(ctx.env, tmpl, actual, generics, &mut bindings, ctx.ns) {
      continue;
    }
    let mut trial = bindings.clone();
    if bind_ret(&mut trial) && bind_generic_vars(ctx.env, tmpl, actual, generics, &mut trial, ctx.ns) {
      bindings = trial;
    } else {
      let (ab, tb) = (actual.to_brief_string(), tmpl.to_brief_string());
      ctx.type_err(
        errors,
        format!("{label} argument #{idx} (`{ab}`) conflicts with generic parameter binding in `{tb}`"),
      );
    }
  }
  let phase1_unsolved = unsolved_generic_names(generics, &bindings);

  let inst_deferred = |idx: usize, actual: &Arc<Ty>, tmpl: &Arc<Ty>, cur: &HashMap<Arc<str>, Arc<Ty>>, with_b: bool, sk: bool| {
    let part = if with_b {
      tmpl.substitute_type_vars_with_where_bounds(cur, &fn_sig.where_bounds)
    } else {
      tmpl.substitute_type_vars(cur)
    };
    let (ps, es) = (ctx.env.resolve_to_fn(actual, ctx.ns)?, ctx.env.resolve_to_fn(&part, ctx.ns)?);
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
          let _ = bind_generic_vars(ctx.env, tmpl, &inst, generics, &mut bindings, ctx.ns);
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

  for (idx, actual) in arg_tys.iter().enumerate() {
    let Some(tmpl) = expected_arg_template(fn_sig, idx) else { break };
    if is_deferred(actual, tmpl)
      && let Some(inst) = inst_deferred(idx, actual, tmpl, &bindings, false, true)
      && !bind_generic_vars(ctx.env, tmpl, &inst, generics, &mut bindings.clone(), ctx.ns)
    {
      let (ab, tb) = (actual.to_brief_string(), tmpl.to_brief_string());
      ctx.type_err(
        errors,
        format!("{label} argument #{idx} (`{ab}`) conflicts with generic parameter binding in `{tb}`"),
      );
    }
    let exp_ty = if bindings.is_empty() {
      tmpl.clone()
    } else {
      tmpl.substitute_type_vars_with_where_bounds(&bindings, &fn_sig.where_bounds)
    };
    if ((allow_stdlib_open_params
      || ctx.allow_decode_dyn
      || (ctx.js_target_mode && fn_sig.open_reason.0 == Some(FnOpenReason::Decode)))
      && matches!(exp_ty.as_ref(), Ty::Dynamic))
      || (allow_stdlib_open_params && matches!(exp_ty.as_ref(), Ty::DynFn) && matches!(actual.as_ref(), Ty::Fn(_)))
    {
      continue;
    }
    ctx.check_subtype_desc(errors, actual, &exp_ty, &format!("{label} argument #{idx}"));
  }

  check_where_bounds(ctx, &fn_sig.where_bounds, &bindings, label, errors);

  let ret_ty = if bindings.is_empty() {
    fn_sig.return_type.clone()
  } else {
    fn_sig
      .return_type
      .substitute_type_vars_with_where_bounds(&bindings, &fn_sig.where_bounds)
  };
  Some(if !generics.is_empty() {
    generalize_returned_fn(ret_ty, fn_sig, &bindings, &phase1_unsolved)
  } else {
    ret_ty
  })
}
