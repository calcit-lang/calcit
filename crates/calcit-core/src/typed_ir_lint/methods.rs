//! Method dispatch resolution and polymorphic/multi-case function signature call checking.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::calcit::{
  CORE_NS, CalcitEnumDef, CalcitFnTypeAnnotation, CalcitGenericBound, CalcitStructDef, CalcitTrait, CalcitTypeAnnotation, FnOpenReason,
};

use super::CoreLintError;
use super::calls::{CallLintArgs, verify_direct_call};
use super::defs::FnVerifyCtx;
use super::generics::{
  bind_generic_vars, check_where_bounds, insert_type_var_binding, instantiate_poly_fn_against, substitute_fn_sig_types,
};
use super::stdlib::CORE_STDLIB_INDEX;
use super::subtype::{
  builtin_primitive_traits, canonical_type_var_name, contains_dynamic_type, primitive_methods_symbol, specialize_trait_method_sig,
};

fn prepend_receiver(recv_ty: &Arc<CalcitTypeAnnotation>, arg_tys: &[Arc<CalcitTypeAnnotation>]) -> Vec<Arc<CalcitTypeAnnotation>> {
  let mut full_args = Vec::with_capacity(1 + arg_tys.len());
  full_args.push(recv_ty.clone());
  full_args.extend(arg_tys.iter().cloned());
  full_args
}

#[allow(clippy::too_many_arguments)]
fn try_verify_core_method_table_call(
  ctx: &FnVerifyCtx<'_, '_>,
  methods_sym: &str,
  recv_ty: &Arc<CalcitTypeAnnotation>,
  clean_method: &str,
  arg_tys: &[Arc<CalcitTypeAnnotation>],
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Option<Arc<CalcitTypeAnnotation>>> {
  let (target_ns, target_def) = CORE_STDLIB_INDEX
    .method_targets
    .get(&(methods_sym.to_owned(), clean_method.to_owned()))?;
  let full_args = prepend_receiver(recv_ty, arg_tys);
  let empty_scope = HashMap::new();
  Some(verify_direct_call(
    ctx,
    target_ns,
    target_def,
    CallLintArgs {
      raw_args: None,
      arg_tys: &full_args,
      scope: &empty_scope,
    },
    expected_ret_hint,
    label,
    errors,
  ))
}

fn expected_arg_template(fn_sig: &CalcitFnTypeAnnotation, idx: usize) -> Option<&Arc<CalcitTypeAnnotation>> {
  fn_sig.arg_types.get(idx).or(fn_sig.rest_type.as_ref())
}

pub(super) fn unsolved_generic_names(
  generics: &[Arc<str>],
  bindings: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
) -> HashSet<String> {
  generics
    .iter()
    .map(|g| canonical_type_var_name(g).to_owned())
    .filter(|bare| !bindings.contains_key(bare.as_str()) && !bindings.contains_key(format!("'{bare}").as_str()))
    .collect()
}

pub(super) fn verify_method_call(
  ctx: &FnVerifyCtx<'_, '_>,
  recv_ty: &Arc<CalcitTypeAnnotation>,
  method: &str,
  arg_tys: &[Arc<CalcitTypeAnnotation>],
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let clean_method = method.trim_start_matches('.').trim_start_matches(':');
  let label = format!("method call `.{clean_method}`");

  let unfolded_recv = ctx.env.unfold_type_alias(recv_ty, ctx.ns);

  // 1. Trait object / trait value / external-object trait / bounded type variable dispatch.
  let candidate_traits: Vec<Arc<CalcitTrait>> = match unfolded_recv.as_ref() {
    CalcitTypeAnnotation::DynTrait(t) => vec![t.clone()],
    CalcitTypeAnnotation::TraitSet(ts) => ts.as_ref().clone(),
    CalcitTypeAnnotation::TypeVar(var_name) => {
      let canon = canonical_type_var_name(var_name);
      ctx
        .type_var_bounds
        .get(canon)
        .or_else(|| ctx.type_var_bounds.get(var_name))
        .cloned()
        .unwrap_or_default()
    }
    _ => ctx.env.resolve_trait(&unfolded_recv, ctx.ns).into_iter().collect(),
  };

  for t in &candidate_traits {
    if let Some(method_ty) = lookup_trait_method_type(t, clean_method)
      && let Some(method_sig) = ctx.env.resolve_to_fn(&method_ty, ctx.ns)
    {
      let full_args = prepend_receiver(recv_ty, arg_tys);
      let mut specialized_sig = specialize_trait_method_sig(&method_sig, recv_ty);
      if !specialized_sig.arg_types.is_empty() {
        specialized_sig.arg_types[0] = recv_ty.clone();
      }
      return check_fn_signature_call(ctx, &specialized_sig, None, false, &full_args, expected_ret_hint, &label, errors);
    }
  }

  // 2. Nominal `Struct` / `Enum` attached impls and program `ImplDef`s.
  if let Some((struct_def, _)) = ctx.env.resolve_struct(&unfolded_recv, ctx.ns)
    && let Some(ret) = try_resolve_nominal_impl_method(
      ctx,
      NominalTarget::Struct(&struct_def),
      recv_ty,
      clean_method,
      arg_tys,
      expected_ret_hint,
      &label,
      errors,
    )
  {
    return Some(ret);
  }
  if let Some((enum_def, _)) = ctx.env.resolve_enum(&unfolded_recv, ctx.ns) {
    if let Some(ret) = try_resolve_nominal_impl_method(
      ctx,
      NominalTarget::Enum(&enum_def),
      recv_ty,
      clean_method,
      arg_tys,
      expected_ret_hint,
      &label,
      errors,
    ) {
      return Some(ret);
    }
    // Built-in `Option` / `Result` convenience methods in `calcit.core` (`option:<method>` / `result:<method>`).
    let core_enum_prefix = match enum_def.definition_ref().map(AsRef::as_ref) {
      Some("calcit.core/Option") => Some("option"),
      Some("calcit.core/Result") => Some("result"),
      _ => None,
    };
    if let Some(prefix) = core_enum_prefix {
      let helper_name = format!("{prefix}:{clean_method}");
      if CORE_STDLIB_INDEX
        .schemas
        .contains_key(&(Arc::from(CORE_NS), Arc::from(helper_name.as_str())))
      {
        let full_args = prepend_receiver(recv_ty, arg_tys);
        let empty_scope = HashMap::new();
        return verify_direct_call(
          ctx,
          CORE_NS,
          helper_name.as_str(),
          CallLintArgs {
            raw_args: None,
            arg_tys: &full_args,
            scope: &empty_scope,
          },
          expected_ret_hint,
          &label,
          errors,
        );
      }
    }
  }

  // 4. Built-in primitive & collection methods from `core_snapshot`.
  if let Some(methods_sym) = primitive_methods_symbol(&unfolded_recv)
    && let Some(result) =
      try_verify_core_method_table_call(ctx, methods_sym, recv_ty, clean_method, arg_tys, expected_ret_hint, &label, errors)
  {
    return result;
  }

  // 5. Built-in core trait methods (`ToString .to-string`, `Len .len`, `Countable .count`, `Emptyable .empty`).
  for trait_name in builtin_primitive_traits(&unfolded_recv)
    .iter()
    .chain(CalcitTypeAnnotation::BUILTIN_STRUCT_TRAIT_NAMES.iter())
    .chain(CalcitTypeAnnotation::BUILTIN_ENUM_TRAIT_NAMES.iter())
  {
    if let Some(core_trait) = CORE_STDLIB_INDEX.traits.get(&format!("{CORE_NS}/{trait_name}"))
      && ctx
        .env
        .type_implements_trait(&unfolded_recv, core_trait, ctx.ns, &ctx.type_var_bounds)
      && let Some(method_ty) = lookup_trait_method_type(core_trait, clean_method)
      && let Some(method_sig) = ctx.env.resolve_to_fn(&method_ty, CORE_NS)
    {
      let full_args = prepend_receiver(recv_ty, arg_tys);
      let specialized_sig = specialize_trait_method_sig(&method_sig, recv_ty);
      return check_fn_signature_call(ctx, &specialized_sig, None, true, &full_args, expected_ret_hint, &label, errors);
    }
  }

  ctx.trait_err(
    errors,
    format!(
      "unresolved method `.{clean_method}` on receiver of type `{}`",
      recv_ty.to_brief_string()
    ),
  );
  None
}

enum NominalTarget<'a> {
  Struct(&'a Arc<CalcitStructDef>),
  Enum(&'a Arc<CalcitEnumDef>),
}

#[allow(clippy::too_many_arguments)]
fn try_resolve_nominal_impl_method(
  ctx: &FnVerifyCtx<'_, '_>,
  target: NominalTarget<'_>,
  recv_ty: &Arc<CalcitTypeAnnotation>,
  clean_method: &str,
  arg_tys: &[Arc<CalcitTypeAnnotation>],
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let full_args = prepend_receiver(recv_ty, arg_tys);
  let (attached_impls, target_struct, target_enum) = match target {
    NominalTarget::Struct(s) => (s.impls.as_slice(), Some(s), None),
    NominalTarget::Enum(e) => (e.impls(), None, Some(e)),
  };

  for imp in attached_impls {
    if let Some(origin) = imp.origin()
      && let Some(method_ty) = lookup_trait_method_type(origin, clean_method)
      && let Some(method_sig) = ctx.env.resolve_to_fn(&method_ty, ctx.ns)
    {
      let specialized_sig = specialize_trait_method_sig(&method_sig, recv_ty);
      return check_fn_signature_call(ctx, &specialized_sig, None, false, &full_args, expected_ret_hint, label, errors);
    }
  }

  for (imp_ns, imp_def) in &ctx.env.impls {
    for (m_tag, m_expr) in &imp_def.methods {
      if m_tag.ref_str() == clean_method
        && let Some(fn_sig) = ctx.env.resolve_to_fn(&m_expr.ty, imp_ns)
        && let Some(first_param) = fn_sig.arg_types.first()
        && ctx.env.impl_method_matches_nominal(imp_ns, first_param, target_struct, target_enum)
      {
        return check_fn_signature_call(ctx, &fn_sig, None, false, &full_args, expected_ret_hint, label, errors);
      }
    }
  }

  None
}

pub(super) fn lookup_trait_method_type(trait_def: &CalcitTrait, method_name: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  if let Some(idx) = trait_def.method_index(method_name)
    && let Some(ty) = trait_def.method_types.get(idx)
  {
    return Some(ty.clone());
  }
  for req in trait_def.requires.iter() {
    if let Some(ty) = lookup_trait_method_type(req, method_name) {
      return Some(ty);
    }
  }
  None
}

pub(super) fn join_homogeneous_elements(
  ctx: &FnVerifyCtx<'_, '_>,
  label: &str,
  arg_tys: &[Arc<CalcitTypeAnnotation>],
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let mut acc = Arc::new(CalcitTypeAnnotation::Never);
  for (idx, ty) in arg_tys.iter().enumerate() {
    match ctx.env.join_types(&acc, ty, ctx.ns) {
      Some(joined) => acc = joined,
      None => {
        ctx.type_err(
          errors,
          format!(
            "{label} element #{idx} has incompatible type `{}` vs previous `{}`",
            ty.to_brief_string(),
            acc.to_brief_string()
          ),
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
  arg_tys: &[Arc<CalcitTypeAnnotation>],
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  // Try overloaded `:cases` first (used by polymorphic stdlib functions like `map` and `filter`).
  if !fn_sig.cases.is_empty() {
    let try_sig = |sig: &CalcitFnTypeAnnotation, arity: Option<crate::calcit::ProcArity>| {
      let mut trial_errors = Vec::new();
      check_single_fn_case(
        ctx,
        sig,
        arity,
        allow_stdlib_open_params,
        arg_tys,
        expected_ret_hint,
        label,
        &mut trial_errors,
      )
      .filter(|ret| trial_errors.is_empty() && (!contains_dynamic_type(ret) || ctx.allow_decode_dyn))
    };
    for case_sig in fn_sig.cases.iter() {
      if let Some(matched_ret) = try_sig(case_sig, None) {
        return Some(matched_ret);
      }
    }
    if fn_sig.open_reason.0.is_none()
      && !contains_dynamic_type(&fn_sig.return_type)
      && let Some(matched_ret) = try_sig(fn_sig, override_arity)
    {
      return Some(matched_ret);
    }
    ctx.type_err(
      errors,
      format!(
        "{label} arguments ({}) did not match any typed overload case",
        arg_tys.iter().map(|t| t.to_brief_string()).collect::<Vec<_>>().join(", ")
      ),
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

fn freshen_callee_generics(fn_sig: &CalcitFnTypeAnnotation) -> CalcitFnTypeAnnotation {
  let mut raw_sig_vars = Vec::new();
  for t in fn_sig
    .arg_types
    .iter()
    .chain(std::iter::once(&fn_sig.return_type))
    .chain(fn_sig.rest_type.iter())
  {
    t.walk_components(&mut |node| {
      if let CalcitTypeAnnotation::TypeVar(v) = node {
        raw_sig_vars.push(v.clone());
      }
      true
    });
  }
  let mut fresh_generics: Vec<Arc<str>> = Vec::with_capacity(fn_sig.generics.len());
  let mut fresh_map: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  for (gi, g) in fn_sig.generics.iter().enumerate() {
    let bare = canonical_type_var_name(g);
    let fresh_name: Arc<str> = Arc::from(format!("#callee_gen_{gi}_{bare}"));
    let fresh_tv = Arc::new(CalcitTypeAnnotation::TypeVar(fresh_name.clone()));
    fresh_generics.push(fresh_name);
    insert_type_var_binding(&mut fresh_map, g, fresh_tv.clone());
    for raw_v in &raw_sig_vars {
      if canonical_type_var_name(raw_v) == bare {
        fresh_map.insert(raw_v.clone(), fresh_tv.clone());
      }
    }
  }
  let fresh_bounds: Vec<CalcitGenericBound> = fn_sig
    .where_bounds
    .iter()
    .map(|wb| {
      let bare = canonical_type_var_name(&wb.name);
      let mut cloned = wb.clone();
      if let Some(fg) = fresh_generics
        .iter()
        .find(|fg| fg.strip_prefix("#callee_gen_").and_then(|s| s.split_once('_')).map(|(_, b)| b) == Some(bare))
      {
        cloned.name = fg.clone();
      }
      cloned
    })
    .collect();
  let mut freshened = substitute_fn_sig_types(fn_sig, &fresh_map, true);
  freshened.generics = Arc::new(fresh_generics);
  freshened.where_bounds = Arc::new(fresh_bounds);
  freshened
}

fn generalize_returned_fn(
  ret_ty: Arc<CalcitTypeAnnotation>,
  fn_sig: &CalcitFnTypeAnnotation,
  bindings: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  phase1_solved: &HashSet<String>,
) -> Arc<CalcitTypeAnnotation> {
  if !matches!(ret_ty.as_ref(), CalcitTypeAnnotation::Fn(ret_fn) if ret_fn.generics.is_empty()) {
    return ret_ty;
  }
  let mut free_in_ret = Vec::new();
  collect_type_vars_ordered(&ret_ty, &mut free_in_ret);
  let (mut rigid, mut raw_gen) = (HashSet::new(), Vec::new());
  for v in free_in_ret {
    let bare = canonical_type_var_name(&v);
    if bare.starts_with("#cb") || bare.starts_with("#hint_gen_") || (bare.starts_with("#callee_gen_") && !phase1_solved.contains(bare))
    {
      raw_gen.push(v);
    } else {
      rigid.insert(bare.to_owned());
    }
  }
  if raw_gen.is_empty() {
    return ret_ty;
  }
  let mut alpha_map = HashMap::new();
  let mut clean_generics = Vec::with_capacity(raw_gen.len());
  let mut used_names = rigid;
  let mut generalized_bounds = Vec::new();
  for (idx, raw_v) in raw_gen.into_iter().enumerate() {
    let bare = canonical_type_var_name(&raw_v);
    let preferred = ["#callee_gen_", "#hint_gen_", "#cb"]
      .iter()
      .find_map(|p| bare.strip_prefix(p).and_then(|s| s.split_once('_')).map(|(_, orig)| orig))
      .unwrap_or(bare);
    let chosen = if !preferred.starts_with('#') && !used_names.contains(preferred) {
      preferred.to_owned()
    } else {
      (idx..)
        .map(|n| format!("__gen_{n}"))
        .find(|cand| !used_names.contains(cand))
        .expect("unbounded range")
    };
    used_names.insert(chosen.clone());
    let chosen_arc: Arc<str> = Arc::from(chosen.as_str());
    if chosen.as_str() != bare {
      insert_type_var_binding(&mut alpha_map, &raw_v, Arc::new(CalcitTypeAnnotation::TypeVar(chosen_arc.clone())));
    }
    for bound in fn_sig.where_bounds.iter() {
      let bname = canonical_type_var_name(&bound.name);
      let matches_var = match bindings.get(bname).map(Arc::as_ref) {
        Some(CalcitTypeAnnotation::TypeVar(v)) => canonical_type_var_name(v) == bare,
        Some(_) => false,
        None => bname == bare,
      };
      if matches_var {
        generalized_bounds.push(CalcitGenericBound {
          name: chosen_arc.clone(),
          traits: bound.traits.clone(),
        });
      }
    }
    clean_generics.push(chosen_arc);
  }
  let renamed_ret = if alpha_map.is_empty() {
    ret_ty
  } else {
    ret_ty.substitute_type_vars(&alpha_map)
  };
  let CalcitTypeAnnotation::Fn(renamed_fn) = renamed_ret.as_ref() else {
    return renamed_ret;
  };
  let mut poly_ret = renamed_fn.as_ref().clone();
  poly_ret.generics = Arc::new(clean_generics);
  Arc::make_mut(&mut poly_ret.where_bounds).extend(generalized_bounds);
  Arc::new(CalcitTypeAnnotation::Fn(Arc::new(poly_ret)))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn check_single_fn_case(
  ctx: &FnVerifyCtx<'_, '_>,
  fn_sig: &CalcitFnTypeAnnotation,
  override_arity: Option<crate::calcit::ProcArity>,
  allow_stdlib_open_params: bool,
  arg_tys: &[Arc<CalcitTypeAnnotation>],
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let arity = override_arity.unwrap_or_else(|| fn_sig.call_arity());
  if !ctx.check_arity(errors, label, arg_tys.len(), arity.min, arity.max) {
    return None;
  }

  // Freshen callee generics apart from any enclosing rigid type parameters so an outer type
  // parameter captured by a callback (e.g. `make<A>` inside `outer<A>`) cannot collide with the
  // callee's own quantified variable names or be falsely generalized onto a returned `Fn`.
  let freshened_sig_storage = (!fn_sig.generics.is_empty()).then(|| freshen_callee_generics(fn_sig));
  let fn_sig = freshened_sig_storage.as_ref().unwrap_or(fn_sig);
  let generics: &[Arc<str>] = fn_sig.generics.as_slice();
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();

  let is_deferred_poly_callback = |a: &Arc<CalcitTypeAnnotation>, expected_tmpl: &Arc<CalcitTypeAnnotation>| {
    !generics.is_empty()
      && ctx.env.resolve_to_fn(expected_tmpl, ctx.ns).is_some()
      && matches!(ctx.env.unfold_type_alias(a, ctx.ns).as_ref(), CalcitTypeAnnotation::Fn(sig) if !sig.generics.is_empty())
  };
  // Allow return-only or still-unsolved callee type variables to bind from `expected_ret_hint`
  // before/after polymorphic callback instantiation (e.g. `json:parse`, `&fn:map identity identity`).
  // Freshen the hint's quantified variables to `#hint_gen_{hi}_{bare}` so spelling matches against
  // rigid enclosing type parameters (fixed by arguments in Phase 1) can never falsely generalize them.
  let effective_ret_hint = if let Some(ret_fn) = ctx.env.resolve_to_fn(expected_ret_hint, ctx.ns)
    && !ret_fn.generics.is_empty()
  {
    let mut hint_map: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
    for (hi, g) in ret_fn.generics.iter().enumerate() {
      let bare = canonical_type_var_name(g);
      let fresh_hint: Arc<str> = Arc::from(format!("#hint_gen_{hi}_{bare}"));
      insert_type_var_binding(&mut hint_map, g, Arc::new(CalcitTypeAnnotation::TypeVar(fresh_hint)));
    }
    let mut stripped = substitute_fn_sig_types(&ret_fn, &hint_map, true);
    stripped.generics = Arc::new(vec![]);
    Arc::new(CalcitTypeAnnotation::Fn(Arc::new(stripped)))
  } else {
    expected_ret_hint.clone()
  };

  // Phase 1: bind callee generics from monomorphic arguments (and bare value parameters). A
  // polymorphic callback passed to an expected `Fn` slot carries its own type variables, which
  // must be instantiated in Phase 2 instead of leaking into the callee's bindings.
  for (idx, actual_arg) in arg_tys.iter().enumerate() {
    let Some(expected_tmpl) = expected_arg_template(fn_sig, idx) else {
      break;
    };
    if is_deferred_poly_callback(actual_arg, expected_tmpl) {
      continue;
    }
    if !bind_generic_vars(ctx.env, expected_tmpl, actual_arg, generics, &mut bindings, ctx.ns) {
      let mut resolved_via_ret_hint = false;
      if !generics.is_empty() && !contains_dynamic_type(&effective_ret_hint) {
        let mut trial = bindings.clone();
        if bind_generic_vars(ctx.env, &fn_sig.return_type, &effective_ret_hint, generics, &mut trial, ctx.ns)
          && bind_generic_vars(ctx.env, expected_tmpl, actual_arg, generics, &mut trial, ctx.ns)
        {
          bindings = trial;
          resolved_via_ret_hint = true;
        }
      }
      if !resolved_via_ret_hint {
        ctx.type_err(
          errors,
          format!(
            "{label} argument #{idx} (`{}`) conflicts with generic parameter binding in `{}`",
            actual_arg.to_brief_string(),
            expected_tmpl.to_brief_string()
          ),
        );
      }
    }
  }
  let phase1_solved_generics: HashSet<String> = generics
    .iter()
    .map(|g| canonical_type_var_name(g).to_owned())
    .filter(|bare| bindings.contains_key(bare.as_str()) || bindings.contains_key(format!("'{bare}").as_str()))
    .collect();

  let instantiate_deferred = |idx: usize,
                              actual_arg: &Arc<CalcitTypeAnnotation>,
                              expected_tmpl: &Arc<CalcitTypeAnnotation>,
                              cur_bindings: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
                              with_bounds: bool,
                              allow_skolems: bool|
   -> Option<Arc<CalcitTypeAnnotation>> {
    let unsolved_callee = unsolved_generic_names(generics, cur_bindings);
    let partial = if with_bounds {
      expected_tmpl.substitute_type_vars_with_where_bounds(cur_bindings, &fn_sig.where_bounds)
    } else {
      expected_tmpl.substitute_type_vars(cur_bindings)
    };
    let (poly_sig, expected_sig) = (ctx.env.resolve_to_fn(actual_arg, ctx.ns)?, ctx.env.resolve_to_fn(&partial, ctx.ns)?);
    instantiate_poly_fn_against(ctx, &poly_sig, &expected_sig, &unsolved_callee, idx, allow_skolems)
      .map(|inst_sig| Arc::new(CalcitTypeAnnotation::Fn(Arc::new(inst_sig))))
  };

  // Phase 2: instantiate each polymorphic callback against the partially solved parameter type,
  // revisiting deferred callbacks until bindings reach a fixed point regardless of callback order
  // or composition chain length, then validating conflicts only after `effective_ret_hint` settles.
  let max_iters = arg_tys.len().saturating_add(3);
  let mut ret_hint_applied = false;
  for allow_skolems in [false, true] {
    for _ in 0..max_iters {
      let prev_len = bindings.len();
      let prev_snapshot: Vec<(Arc<str>, Arc<CalcitTypeAnnotation>)> = bindings.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
      for (idx, actual_arg) in arg_tys.iter().enumerate() {
        let Some(expected_tmpl) = expected_arg_template(fn_sig, idx) else {
          break;
        };
        if is_deferred_poly_callback(actual_arg, expected_tmpl)
          && let Some(inst_ty) = instantiate_deferred(idx, actual_arg, expected_tmpl, &bindings, true, allow_skolems)
        {
          let _ = bind_generic_vars(ctx.env, expected_tmpl, &inst_ty, generics, &mut bindings, ctx.ns);
        }
      }
      if !ret_hint_applied && !generics.is_empty() && !contains_dynamic_type(&effective_ret_hint) {
        ret_hint_applied = true;
        let _ = bind_generic_vars(ctx.env, &fn_sig.return_type, &effective_ret_hint, generics, &mut bindings, ctx.ns);
      }
      if bindings.len() == prev_len && prev_snapshot.iter().all(|(k, v)| bindings.get(k) == Some(v)) {
        break;
      }
    }
  }

  if !generics.is_empty() && !contains_dynamic_type(&effective_ret_hint) {
    let _ = bind_generic_vars(ctx.env, &fn_sig.return_type, &effective_ret_hint, generics, &mut bindings, ctx.ns);
  }

  // Validate deferred polymorphic callbacks against the settled final bindings.
  for (idx, actual_arg) in arg_tys.iter().enumerate() {
    let Some(expected_tmpl) = expected_arg_template(fn_sig, idx) else {
      break;
    };
    if is_deferred_poly_callback(actual_arg, expected_tmpl)
      && let Some(inst_ty) = instantiate_deferred(idx, actual_arg, expected_tmpl, &bindings, false, true)
      && !bind_generic_vars(ctx.env, expected_tmpl, &inst_ty, generics, &mut bindings.clone(), ctx.ns)
    {
      ctx.type_err(
        errors,
        format!(
          "{label} argument #{idx} (`{}`) conflicts with generic parameter binding in `{}`",
          actual_arg.to_brief_string(),
          expected_tmpl.to_brief_string()
        ),
      );
    }
  }

  for (idx, actual_arg) in arg_tys.iter().enumerate() {
    let Some(expected_tmpl) = expected_arg_template(fn_sig, idx) else {
      break;
    };
    let expected_ty = if bindings.is_empty() {
      expected_tmpl.clone()
    } else {
      expected_tmpl.substitute_type_vars_with_where_bounds(&bindings, &fn_sig.where_bounds)
    };
    if (allow_stdlib_open_params || ctx.allow_decode_dyn || (ctx.js_target_mode && fn_sig.open_reason.0 == Some(FnOpenReason::Decode)))
      && matches!(expected_ty.as_ref(), CalcitTypeAnnotation::Dynamic)
    {
      continue;
    }
    if allow_stdlib_open_params
      && matches!(expected_ty.as_ref(), CalcitTypeAnnotation::DynFn)
      && matches!(actual_arg.as_ref(), CalcitTypeAnnotation::Fn(_))
    {
      continue;
    }
    ctx.check_subtype(errors, actual_arg, &expected_ty, || {
      format!(
        "{label} argument #{idx} synthesizes `{}`, expected `{}`",
        actual_arg.to_brief_string(),
        expected_ty.to_brief_string()
      )
    });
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
    generalize_returned_fn(ret_ty, fn_sig, &bindings, &phase1_solved_generics)
  } else {
    ret_ty
  })
}

pub(super) fn collect_type_vars_ordered(ty: &CalcitTypeAnnotation, out: &mut Vec<Arc<str>>) {
  ty.walk_components(&mut |node| {
    if let CalcitTypeAnnotation::TypeVar(v) = node {
      let bare: Arc<str> = Arc::from(canonical_type_var_name(v));
      if !out.contains(&bare) {
        out.push(bare);
      }
    }
    true
  });
}
