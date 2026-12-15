//! Method dispatch resolution and polymorphic/multi-case function signature call checking.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::calcit::{
  CORE_NS, CalcitEnumDef, CalcitFnTypeAnnotation, CalcitGenericBound, CalcitImpl, CalcitStructDef, CalcitTrait, CalcitTypeAnnotation,
  FnOpenReason,
};

use super::calls::{CallLintArgs, verify_direct_call};
use super::defs::{FnVerifyCtx, push_err};
use super::generics::{bind_generic_vars, check_where_bounds, instantiate_poly_fn_against};
use super::stdlib::CORE_STDLIB_INDEX;
use super::subtype::{
  builtin_primitive_traits, builtin_trait_names_for_enum, builtin_trait_names_for_struct, canonical_type_var_name,
  contains_dynamic_type, primitive_methods_symbol, same_enum_identity, same_struct_identity, specialize_trait_method_sig,
};
use super::{CoreLintError, CoreLintErrorKind};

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
    CalcitTypeAnnotation::DynTrait(t) | CalcitTypeAnnotation::Trait(t) => vec![t.clone()],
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
      let mut full_args = Vec::with_capacity(1 + arg_tys.len());
      full_args.push(recv_ty.clone());
      full_args.extend(arg_tys.iter().cloned());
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
      &struct_def.impls,
      Some(&struct_def),
      None,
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
      enum_def.impls(),
      None,
      Some(&enum_def),
      recv_ty,
      clean_method,
      arg_tys,
      expected_ret_hint,
      &label,
      errors,
    ) {
      return Some(ret);
    }
    // Built-in `Option` / `Result` convenience methods in `calcit.core` (`&core-option-methods` / `&core-result-methods`).
    if let Some(def_ref) = enum_def.definition_ref().map(AsRef::as_ref) {
      let core_enum_methods = match def_ref {
        "calcit.core/Option" => Some("&core-option-methods"),
        "calcit.core/Result" => Some("&core-result-methods"),
        _ => None,
      };
      if let Some(methods_sym) = core_enum_methods
        && let Some((target_ns, target_def)) = CORE_STDLIB_INDEX
          .method_targets
          .get(&(methods_sym.to_owned(), clean_method.to_owned()))
      {
        let mut full_args = Vec::with_capacity(1 + arg_tys.len());
        full_args.push(recv_ty.clone());
        full_args.extend(arg_tys.iter().cloned());
        let empty_scope = HashMap::new();
        return verify_direct_call(
          ctx,
          target_ns,
          target_def,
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
    && let Some((target_ns, target_def)) = CORE_STDLIB_INDEX
      .method_targets
      .get(&(methods_sym.to_owned(), clean_method.to_owned()))
  {
    let mut full_args = Vec::with_capacity(1 + arg_tys.len());
    full_args.push(recv_ty.clone());
    full_args.extend(arg_tys.iter().cloned());
    let empty_scope = HashMap::new();
    return verify_direct_call(
      ctx,
      target_ns,
      target_def,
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

  // 5. Built-in core trait methods (`ToString .to-string`, `Len .len`, `Countable .count`, `Emptyable .empty`).
  for trait_name in builtin_primitive_traits(&unfolded_recv)
    .iter()
    .chain(builtin_trait_names_for_struct().iter())
    .chain(builtin_trait_names_for_enum().iter())
  {
    if let Some(core_trait) = CORE_STDLIB_INDEX.traits.get(&format!("{CORE_NS}/{trait_name}"))
      && ctx
        .env
        .type_implements_trait(&unfolded_recv, core_trait, ctx.ns, &ctx.type_var_bounds)
      && let Some(method_ty) = lookup_trait_method_type(core_trait, clean_method)
      && let Some(method_sig) = ctx.env.resolve_to_fn(&method_ty, CORE_NS)
    {
      let mut full_args = Vec::with_capacity(1 + arg_tys.len());
      full_args.push(recv_ty.clone());
      full_args.extend(arg_tys.iter().cloned());
      let specialized_sig = specialize_trait_method_sig(&method_sig, recv_ty);
      return check_fn_signature_call(ctx, &specialized_sig, None, true, &full_args, expected_ret_hint, &label, errors);
    }
  }

  push_err(
    errors,
    ctx.owner,
    CoreLintErrorKind::InvalidTraitOp,
    format!(
      "unresolved method `.{clean_method}` on receiver of type `{}`",
      recv_ty.to_brief_string()
    ),
  );
  None
}

#[allow(clippy::too_many_arguments)]
pub(super) fn try_resolve_nominal_impl_method(
  ctx: &FnVerifyCtx<'_, '_>,
  attached_impls: &[Arc<CalcitImpl>],
  target_struct: Option<&Arc<CalcitStructDef>>,
  target_enum: Option<&Arc<CalcitEnumDef>>,
  recv_ty: &Arc<CalcitTypeAnnotation>,
  clean_method: &str,
  arg_tys: &[Arc<CalcitTypeAnnotation>],
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let mut full_args = Vec::with_capacity(1 + arg_tys.len());
  full_args.push(recv_ty.clone());
  full_args.extend(arg_tys.iter().cloned());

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
      if m_tag.ref_str() != clean_method {
        continue;
      }
      if let Some(fn_sig) = ctx.env.resolve_to_fn(&m_expr.ty, imp_ns)
        && let Some(first_param) = fn_sig.arg_types.first()
      {
        let matches_recv = if let Some(s) = target_struct {
          ctx
            .env
            .resolve_struct(first_param, imp_ns)
            .is_some_and(|(rs, _)| same_struct_identity(&rs, s))
        } else if let Some(e) = target_enum {
          ctx
            .env
            .resolve_enum(first_param, imp_ns)
            .is_some_and(|(re, _)| same_enum_identity(&re, e))
        } else {
          false
        };
        if matches_recv {
          return check_fn_signature_call(ctx, &fn_sig, None, false, &full_args, expected_ret_hint, label, errors);
        }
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
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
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
    for case_sig in fn_sig.cases.iter() {
      let mut trial_errors = Vec::new();
      if let Some(matched_ret) = check_single_fn_case(
        ctx,
        case_sig,
        None,
        allow_stdlib_open_params,
        arg_tys,
        expected_ret_hint,
        label,
        &mut trial_errors,
      ) && trial_errors.is_empty()
        && (!contains_dynamic_type(&matched_ret) || ctx.allow_decode_dyn)
      {
        return Some(matched_ret);
      }
    }
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::TypeMismatch,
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
  if arg_tys.len() < arity.min || arity.max.is_some_and(|max| arg_tys.len() > max) {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::ArityMismatch,
      format!(
        "{label} expects {}..{} argument(s), got {}",
        arity.min,
        arity.max.map_or_else(|| "*".to_owned(), |m| m.to_string()),
        arg_tys.len()
      ),
    );
    return None;
  }

  // Freshen callee generics apart from any enclosing rigid type parameters so an outer type
  // parameter captured by a callback (e.g. `make<A>` inside `outer<A>`) cannot collide with the
  // callee's own quantified variable names or be falsely generalized onto a returned `Fn`.
  let freshened_sig_storage: Option<CalcitFnTypeAnnotation> = if !fn_sig.generics.is_empty() {
    let mut fresh_generics: Vec<Arc<str>> = Vec::with_capacity(fn_sig.generics.len());
    let mut fresh_map: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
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
    for (gi, g) in fn_sig.generics.iter().enumerate() {
      let bare = canonical_type_var_name(g);
      let fresh_name: Arc<str> = Arc::from(format!("#callee_gen_{gi}_{bare}"));
      let fresh_tv = Arc::new(CalcitTypeAnnotation::TypeVar(fresh_name.clone()));
      fresh_generics.push(fresh_name);
      fresh_map.insert(g.clone(), fresh_tv.clone());
      fresh_map.insert(Arc::from(bare), fresh_tv.clone());
      fresh_map.insert(Arc::from(format!("'{bare}")), fresh_tv.clone());
      for raw_v in &raw_sig_vars {
        if canonical_type_var_name(raw_v) == bare {
          fresh_map.insert(raw_v.clone(), fresh_tv.clone());
        }
      }
    }
    let mut fresh_bounds: Vec<CalcitGenericBound> = Vec::with_capacity(fn_sig.where_bounds.len());
    for wb in fn_sig.where_bounds.iter() {
      let bare = canonical_type_var_name(&wb.name);
      let mapped_name = fresh_generics
        .iter()
        .find(|fg| fg.strip_prefix("#callee_gen_").and_then(|s| s.split_once('_')).map(|(_, b)| b) == Some(bare))
        .cloned()
        .unwrap_or_else(|| wb.name.clone());
      let mut cloned_wb = wb.clone();
      cloned_wb.name = mapped_name;
      fresh_bounds.push(cloned_wb);
    }
    let mut freshened = fn_sig.clone();
    freshened.generics = Arc::new(fresh_generics);
    freshened.arg_types = fn_sig.arg_types.iter().map(|t| t.substitute_free_type_vars(&fresh_map)).collect();
    freshened.return_type = fn_sig.return_type.substitute_free_type_vars(&fresh_map);
    freshened.rest_type = fn_sig.rest_type.as_ref().map(|r| r.substitute_free_type_vars(&fresh_map));
    freshened.where_bounds = Arc::new(fresh_bounds);
    Some(freshened)
  } else {
    None
  };
  let fn_sig = freshened_sig_storage.as_ref().unwrap_or(fn_sig);
  let generics: &[Arc<str>] = fn_sig.generics.as_slice();
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();

  let fixed_count = fn_sig.arg_types.len();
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
      let tv = Arc::new(CalcitTypeAnnotation::TypeVar(fresh_hint));
      hint_map.insert(g.clone(), tv.clone());
      hint_map.insert(Arc::from(bare), tv.clone());
      hint_map.insert(Arc::from(format!("'{bare}")), tv);
    }
    let mut stripped = ret_fn.as_ref().clone();
    stripped.generics = Arc::new(vec![]);
    stripped.arg_types = stripped.arg_types.iter().map(|t| t.substitute_free_type_vars(&hint_map)).collect();
    stripped.return_type = stripped.return_type.substitute_free_type_vars(&hint_map);
    stripped.rest_type = stripped.rest_type.as_ref().map(|r| r.substitute_free_type_vars(&hint_map));
    Arc::new(CalcitTypeAnnotation::Fn(Arc::new(stripped)))
  } else {
    expected_ret_hint.clone()
  };

  // Phase 1: bind callee generics from monomorphic arguments (and bare value parameters). A
  // polymorphic callback passed to an expected `Fn` slot carries its own type variables, which
  // must be instantiated in Phase 2 instead of leaking into the callee's bindings.
  for (idx, actual_arg) in arg_tys.iter().enumerate() {
    let expected_tmpl = if idx < fixed_count {
      &fn_sig.arg_types[idx]
    } else if let Some(rest_ty) = &fn_sig.rest_type {
      rest_ty
    } else {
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
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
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
        let expected_tmpl = if idx < fixed_count {
          &fn_sig.arg_types[idx]
        } else if let Some(rest_ty) = &fn_sig.rest_type {
          rest_ty
        } else {
          break;
        };
        if !is_deferred_poly_callback(actual_arg, expected_tmpl) {
          continue;
        }
        let unsolved_callee: HashSet<String> = generics
          .iter()
          .map(|g| canonical_type_var_name(g).to_owned())
          .filter(|bare| !bindings.contains_key(bare.as_str()) && !bindings.contains_key(format!("'{bare}").as_str()))
          .collect();
        let partial = expected_tmpl.substitute_type_vars(&bindings);
        if let (Some(poly_sig), Some(expected_sig)) =
          (ctx.env.resolve_to_fn(actual_arg, ctx.ns), ctx.env.resolve_to_fn(&partial, ctx.ns))
          && let Some(inst_sig) = instantiate_poly_fn_against(ctx, &poly_sig, &expected_sig, &unsolved_callee, idx, allow_skolems)
        {
          let inst_ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(inst_sig)));
          let _ = bind_generic_vars(ctx.env, expected_tmpl, &inst_ty, generics, &mut bindings, ctx.ns);
        }
      }
      if !ret_hint_applied && !generics.is_empty() && !contains_dynamic_type(&effective_ret_hint) {
        ret_hint_applied = true;
        let _ = bind_generic_vars(ctx.env, &fn_sig.return_type, &effective_ret_hint, generics, &mut bindings, ctx.ns);
      }
      let unchanged = bindings.len() == prev_len && prev_snapshot.iter().all(|(k, v)| bindings.get(k) == Some(v));
      if unchanged {
        break;
      }
    }
  }

  if !generics.is_empty() && !contains_dynamic_type(&effective_ret_hint) {
    let _ = bind_generic_vars(ctx.env, &fn_sig.return_type, &effective_ret_hint, generics, &mut bindings, ctx.ns);
  }

  // Validate deferred polymorphic callbacks against the settled final bindings.
  for (idx, actual_arg) in arg_tys.iter().enumerate() {
    let expected_tmpl = if idx < fixed_count {
      &fn_sig.arg_types[idx]
    } else if let Some(rest_ty) = &fn_sig.rest_type {
      rest_ty
    } else {
      break;
    };
    if !is_deferred_poly_callback(actual_arg, expected_tmpl) {
      continue;
    }
    let unsolved_callee: HashSet<String> = generics
      .iter()
      .map(|g| canonical_type_var_name(g).to_owned())
      .filter(|bare| !bindings.contains_key(bare.as_str()) && !bindings.contains_key(format!("'{bare}").as_str()))
      .collect();
    let partial = expected_tmpl.substitute_type_vars(&bindings);
    if let (Some(poly_sig), Some(expected_sig)) = (ctx.env.resolve_to_fn(actual_arg, ctx.ns), ctx.env.resolve_to_fn(&partial, ctx.ns))
      && let Some(inst_sig) = instantiate_poly_fn_against(ctx, &poly_sig, &expected_sig, &unsolved_callee, idx, true)
    {
      let inst_ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(inst_sig)));
      let mut check_bindings = bindings.clone();
      if !bind_generic_vars(ctx.env, expected_tmpl, &inst_ty, generics, &mut check_bindings, ctx.ns) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!(
            "{label} argument #{idx} (`{}`) conflicts with generic parameter binding in `{}`",
            actual_arg.to_brief_string(),
            expected_tmpl.to_brief_string()
          ),
        );
      }
    }
  }

  for (idx, actual_arg) in arg_tys.iter().enumerate() {
    let expected_tmpl = if idx < fixed_count {
      &fn_sig.arg_types[idx]
    } else if let Some(rest_ty) = &fn_sig.rest_type {
      rest_ty
    } else {
      break;
    };
    let expected_ty = if bindings.is_empty() {
      expected_tmpl.clone()
    } else {
      expected_tmpl.substitute_type_vars(&bindings)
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
    if !ctx.env.is_subtype(actual_arg, &expected_ty, ctx.ns) {
      push_err(
        errors,
        ctx.owner,
        CoreLintErrorKind::TypeMismatch,
        format!(
          "{label} argument #{idx} synthesizes `{}`, expected `{}`",
          actual_arg.to_brief_string(),
          expected_ty.to_brief_string()
        ),
      );
    }
  }

  check_where_bounds(ctx, &fn_sig.where_bounds, &bindings, label, errors);

  let mut ret_ty = if bindings.is_empty() {
    fn_sig.return_type.clone()
  } else {
    fn_sig.return_type.substitute_type_vars(&bindings)
  };
  if !generics.is_empty()
    && let CalcitTypeAnnotation::Fn(ret_fn) = ret_ty.as_ref()
    && ret_fn.generics.is_empty()
  {
    let mut free_in_ret = Vec::new();
    collect_type_vars_ordered(&ret_ty, &mut free_in_ret);
    let mut rigid_in_ret: HashSet<String> = HashSet::new();
    let mut raw_generalized: Vec<Arc<str>> = Vec::new();
    for v in &free_in_ret {
      let bare = canonical_type_var_name(v);
      let can_generalize = bare.starts_with("#cb")
        || bare.starts_with("#hint_gen_")
        || (bare.starts_with("#callee_gen_") && !phase1_solved_generics.contains(bare));
      if can_generalize {
        raw_generalized.push(v.clone());
      } else {
        rigid_in_ret.insert(bare.to_owned());
      }
    }
    if !raw_generalized.is_empty() {
      let mut alpha_map: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
      let mut clean_generics: Vec<Arc<str>> = Vec::with_capacity(raw_generalized.len());
      let mut used_names: HashSet<String> = rigid_in_ret;
      let mut generalized_bounds = Vec::new();
      for (idx, raw_v) in raw_generalized.into_iter().enumerate() {
        let bare = canonical_type_var_name(&raw_v);
        let preferred = bare
          .strip_prefix("#callee_gen_")
          .and_then(|s| s.split_once('_'))
          .map(|(_, orig)| orig)
          .or_else(|| {
            bare
              .strip_prefix("#hint_gen_")
              .and_then(|s| s.split_once('_'))
              .map(|(_, orig)| orig)
          })
          .or_else(|| bare.strip_prefix("#cb").and_then(|s| s.split_once('_')).map(|(_, orig)| orig))
          .unwrap_or(bare);
        let chosen = if !preferred.starts_with('#') && !used_names.contains(preferred) {
          preferred.to_owned()
        } else {
          let mut n = idx;
          loop {
            let cand = format!("__gen_{n}");
            if !used_names.contains(&cand) {
              break cand;
            }
            n += 1;
          }
        };
        used_names.insert(chosen.clone());
        let chosen_arc: Arc<str> = Arc::from(chosen.as_str());
        if chosen.as_str() != bare {
          let tv = Arc::new(CalcitTypeAnnotation::TypeVar(chosen_arc.clone()));
          alpha_map.insert(Arc::from(bare), tv.clone());
          alpha_map.insert(Arc::from(format!("'{bare}")), tv);
        }
        for bound in fn_sig.where_bounds.iter() {
          let bound_name = canonical_type_var_name(&bound.name);
          let substituted = bindings.get(bound_name);
          let bound_on_variable = match substituted.map(Arc::as_ref) {
            Some(CalcitTypeAnnotation::TypeVar(v)) => canonical_type_var_name(v) == bare,
            Some(_) => false,
            None => bound_name == bare,
          };
          if bound_on_variable {
            generalized_bounds.push(CalcitGenericBound {
              name: chosen_arc.clone(),
              traits: bound.traits.clone(),
            });
          }
        }
        clean_generics.push(chosen_arc);
      }
      let renamed_ret = if alpha_map.is_empty() {
        ret_ty.clone()
      } else {
        ret_ty.substitute_type_vars(&alpha_map)
      };
      if let CalcitTypeAnnotation::Fn(renamed_fn) = renamed_ret.as_ref() {
        let mut poly_ret = renamed_fn.as_ref().clone();
        poly_ret.generics = Arc::new(clean_generics);
        Arc::make_mut(&mut poly_ret.where_bounds).extend(generalized_bounds);
        ret_ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(poly_ret)));
      }
    }
  }
  Some(ret_ty)
}

pub(super) fn collect_type_vars_ordered(ty: &CalcitTypeAnnotation, out: &mut Vec<Arc<str>>) {
  match ty {
    CalcitTypeAnnotation::TypeVar(v) => {
      let bare: Arc<str> = Arc::from(canonical_type_var_name(v));
      if !out.contains(&bare) {
        out.push(bare);
      }
    }
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Variadic(inner)
    | CalcitTypeAnnotation::Nullable(inner, _)
    | CalcitTypeAnnotation::AssocType(inner, _) => collect_type_vars_ordered(inner, out),
    CalcitTypeAnnotation::Map(k, v) => {
      collect_type_vars_ordered(k, out);
      collect_type_vars_ordered(v, out);
    }
    CalcitTypeAnnotation::Tuple(xs)
    | CalcitTypeAnnotation::Struct(_, xs)
    | CalcitTypeAnnotation::Enum(_, xs)
    | CalcitTypeAnnotation::TypeRef(_, xs) => {
      for x in xs.iter() {
        collect_type_vars_ordered(x, out);
      }
    }
    CalcitTypeAnnotation::Fn(sig) => {
      for a in &sig.arg_types {
        collect_type_vars_ordered(a, out);
      }
      if let Some(r) = &sig.rest_type {
        collect_type_vars_ordered(r, out);
      }
      collect_type_vars_ordered(&sig.return_type, out);
    }
    _ => {}
  }
}
