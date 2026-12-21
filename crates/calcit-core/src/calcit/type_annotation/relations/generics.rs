use super::super::*;

pub(crate) fn lookup_type_var_binding<'a>(map: &'a TypeBindings, name: &str) -> Option<&'a Arc<CalcitTypeAnnotation>> {
  let bare = CalcitTypeAnnotation::canonical_type_var_name(name);
  map
    .get(bare)
    .or_else(|| map.get(name))
    .or_else(|| map.get(format!("'{bare}").as_str()))
}

pub(crate) fn insert_type_var_binding(map: &mut TypeBindings, raw_name: &Arc<str>, ty: Arc<CalcitTypeAnnotation>) {
  let bare = CalcitTypeAnnotation::canonical_type_var_name(raw_name);
  map.insert(raw_name.clone(), ty.clone());
  map.insert(Arc::from(bare), ty.clone());
  map.insert(Arc::from(format!("'{bare}")), ty);
}

pub(crate) fn build_type_var_subst(generics: &[Arc<str>], type_args: &[Arc<CalcitTypeAnnotation>]) -> TypeBindings {
  let mut subst = TypeBindings::new();
  for (g, a) in generics.iter().zip(type_args) {
    insert_type_var_binding(&mut subst, g, a.clone());
  }
  subst
}

pub(crate) fn mentions_any_type_var(ty: &CalcitTypeAnnotation, targets: &HashSet<String>) -> bool {
  !targets.is_empty()
    && ty.any_component(|node| {
      matches!(
        node,
        CalcitTypeAnnotation::TypeVar(v) if targets.contains(CalcitTypeAnnotation::canonical_type_var_name(v))
      )
    })
}

pub(crate) fn lookup_type_var_bounds<'a>(
  map: &'a HashMap<Arc<str>, Vec<Arc<CalcitTrait>>>,
  name: &str,
) -> Option<&'a Vec<Arc<CalcitTrait>>> {
  map
    .get(CalcitTypeAnnotation::canonical_type_var_name(name))
    .or_else(|| map.get(name))
}

pub(crate) fn unsolved_generic_names(generics: &[Arc<str>], bindings: &TypeBindings) -> HashSet<String> {
  generics
    .iter()
    .filter(|g| lookup_type_var_binding(bindings, g).is_none())
    .map(|g| CalcitTypeAnnotation::canonical_type_var_name(g).to_owned())
    .collect()
}

/// Collect canonical bare type-variable names occurring anywhere inside `ty`.
pub(crate) fn collect_bare_type_var_names(ty: &CalcitTypeAnnotation, out: &mut HashSet<Arc<str>>) {
  ty.walk_components(&mut |node| {
    if let CalcitTypeAnnotation::TypeVar(name) = node {
      out.insert(Arc::from(CalcitTypeAnnotation::canonical_type_var_name(name)));
    }
    true
  });
}

/// Collect raw `TypeVar` names occurring anywhere inside `ty`.
pub(crate) fn collect_raw_type_var_names(ty: &CalcitTypeAnnotation, out: &mut HashSet<Arc<str>>) {
  ty.walk_components(&mut |node| {
    if let CalcitTypeAnnotation::TypeVar(name) = node {
      out.insert(name.clone());
    }
    true
  });
}

/// Collect both raw and canonical bare `TypeVar` names occurring in a template.
pub(crate) fn collect_template_type_var_names(ty: &CalcitTypeAnnotation, out: &mut HashSet<Arc<str>>) {
  ty.walk_components(&mut |node| {
    if let CalcitTypeAnnotation::TypeVar(name) = node {
      out.insert(name.clone());
      out.insert(Arc::from(CalcitTypeAnnotation::canonical_type_var_name(name)));
    }
    true
  });
}

/// Resolver callbacks for structural generic template matching ([`bind_generic_vars_with`]).
/// Allows both self-contained `CoreLintEnv` (without global caches) and `typed_ir`
/// lowering to share one structural traversal over [`CalcitTypeAnnotation`].
pub(crate) trait GenericBindContext {
  fn unfold_template(&self, ty: &CalcitTypeAnnotation) -> Arc<CalcitTypeAnnotation>;
  fn unfold_actual(&self, ty: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation>;
  fn resolve_struct_args(
    &self,
    raw_actual: &Arc<CalcitTypeAnnotation>,
    unfolded_actual: &Arc<CalcitTypeAnnotation>,
  ) -> Option<Vec<Arc<CalcitTypeAnnotation>>>;
  fn resolve_enum_args(
    &self,
    raw_actual: &Arc<CalcitTypeAnnotation>,
    unfolded_actual: &Arc<CalcitTypeAnnotation>,
  ) -> Option<Vec<Arc<CalcitTypeAnnotation>>>;
  fn resolve_fn(
    &self,
    raw_actual: &Arc<CalcitTypeAnnotation>,
    unfolded_actual: &Arc<CalcitTypeAnnotation>,
  ) -> Option<Arc<CalcitFnTypeAnnotation>>;
  /// Combine an existing binding for a type variable with a new occurrence.
  /// Returning `None` rejects the binding as conflicting.
  fn merge_binding(
    &self,
    existing: &Arc<CalcitTypeAnnotation>,
    actual: &Arc<CalcitTypeAnnotation>,
  ) -> Option<Arc<CalcitTypeAnnotation>>;
  /// Whether a template `TypeVar` should be bound (e.g. restricted to declared `generics`).
  fn should_bind_var(&self, name: &str) -> bool;
  /// Whether a bare `Dynamic` actual should be skipped instead of bound.
  fn skip_dynamic_actual(&self) -> bool {
    false
  }
  /// Whether `Nullable(T)` unwraps non-nullable actuals, `Tuple` binds against `List`,
  /// and argument slices zip leniently.
  fn lenient_container_match(&self) -> bool {
    false
  }
}

/// Match `template` against `actual` to bind generic variables via `ctx`.
pub(crate) fn bind_generic_vars_with<C: GenericBindContext>(
  ctx: &C,
  template: &CalcitTypeAnnotation,
  actual: &Arc<CalcitTypeAnnotation>,
  bindings: &mut TypeBindings,
) -> bool {
  let (u_tmpl, u_act) = (ctx.unfold_template(template), ctx.unfold_actual(actual));
  let lenient = ctx.lenient_container_match();
  let bind_slice = |ts: &[Arc<CalcitTypeAnnotation>], acts: &[Arc<CalcitTypeAnnotation>], b: &mut TypeBindings| {
    (lenient || ts.len() == acts.len()) && ts.iter().zip(acts).all(|(t, a)| bind_generic_vars_with(ctx, t, a, b))
  };
  match (u_tmpl.as_ref(), u_act.as_ref()) {
    (CalcitTypeAnnotation::TypeVar(name), _) if ctx.should_bind_var(name) => {
      if ctx.skip_dynamic_actual() && matches!(actual.as_ref(), CalcitTypeAnnotation::Dynamic) {
        return true;
      }
      let bound = match lookup_type_var_binding(bindings, name) {
        Some(existing)
          if existing == actual
            || matches!(
              (existing.as_ref(), actual.as_ref()),
              (CalcitTypeAnnotation::TypeVar(a), CalcitTypeAnnotation::TypeVar(b))
                if a.trim_start_matches('\'') == b.trim_start_matches('\'')
            ) =>
        {
          return true;
        }
        Some(existing) => match ctx.merge_binding(existing, actual) {
          Some(joined) => joined,
          None => return false,
        },
        None => actual.clone(),
      };
      insert_type_var_binding(bindings, name, bound);
      true
    }
    (CalcitTypeAnnotation::List(t), CalcitTypeAnnotation::List(a))
    | (CalcitTypeAnnotation::Set(t), CalcitTypeAnnotation::Set(a))
    | (CalcitTypeAnnotation::Ref(t, _), CalcitTypeAnnotation::Ref(a, _))
    | (CalcitTypeAnnotation::BufList(t), CalcitTypeAnnotation::BufList(a))
    | (CalcitTypeAnnotation::Nullable(t), CalcitTypeAnnotation::Nullable(a))
    | (CalcitTypeAnnotation::JsPromise(t), CalcitTypeAnnotation::JsPromise(a)) => bind_generic_vars_with(ctx, t, a, bindings),
    (CalcitTypeAnnotation::Nullable(t), _) if lenient => bind_generic_vars_with(ctx, t, &u_act, bindings),
    (CalcitTypeAnnotation::List(t), CalcitTypeAnnotation::Tuple(slots)) => {
      CalcitTypeAnnotation::homogeneous_tuple_item(slots).is_none_or(|e| bind_generic_vars_with(ctx, t, e, bindings))
    }
    (CalcitTypeAnnotation::Variadic(t), _) => bind_generic_vars_with(ctx, t, actual, bindings),
    (CalcitTypeAnnotation::Map(tk, tv), CalcitTypeAnnotation::Map(ak, av)) => {
      bind_generic_vars_with(ctx, tk, ak, bindings) && bind_generic_vars_with(ctx, tv, av, bindings)
    }
    (CalcitTypeAnnotation::Tuple(ts), CalcitTypeAnnotation::Tuple(acts)) if lenient || ts.len() == acts.len() => {
      bind_slice(ts, acts, bindings)
    }
    (CalcitTypeAnnotation::Tuple(ts), CalcitTypeAnnotation::List(elem_a)) if lenient => {
      ts.iter().all(|t| bind_generic_vars_with(ctx, t, elem_a, bindings))
    }
    (CalcitTypeAnnotation::AssocType(base, assoc, t_args), _) => {
      let proj =
        CalcitTypeAnnotation::project_associated_type_with_args(base.substitute_type_vars(bindings), assoc.clone(), t_args.clone());
      // Only re-enter template matching when projection actually reduced the outer
      // associated type. If `base` merely substituted to a caller type variable
      // (leaving `AssocType(U, assoc, ..)`), recursing on `proj` would treat `U`
      // as a template variable instead of matching `base` against `u_act`.
      if !matches!(proj.as_ref(), CalcitTypeAnnotation::AssocType(_, pa, _) if pa == assoc) && proj.as_ref() != u_tmpl.as_ref() {
        return bind_generic_vars_with(ctx, &proj, actual, bindings);
      }
      if let CalcitTypeAnnotation::AssocType(ab, aa, a_args) = u_act.as_ref()
        && assoc == aa
        && t_args.len() == a_args.len()
      {
        return bind_generic_vars_with(ctx, base, ab, bindings) && bind_slice(t_args, a_args, bindings);
      }
      true
    }
    (CalcitTypeAnnotation::Struct(_, t_args) | CalcitTypeAnnotation::Enum(_, t_args) | CalcitTypeAnnotation::TypeRef(_, t_args), _)
      if !t_args.is_empty() =>
    {
      if lenient
        && matches!(
          u_tmpl.as_ref(),
          CalcitTypeAnnotation::Enum(_, _) | CalcitTypeAnnotation::TypeRef(_, _)
        )
        && matches!(actual.as_ref(), CalcitTypeAnnotation::Enum(_, a) if a.is_empty())
      {
        let never = Arc::new(CalcitTypeAnnotation::Never);
        return t_args.iter().all(|t| bind_generic_vars_with(ctx, t, &never, bindings));
      }
      let a_args = match u_tmpl.as_ref() {
        CalcitTypeAnnotation::Struct(_, _) => ctx.resolve_struct_args(actual, &u_act),
        CalcitTypeAnnotation::Enum(_, _) => ctx.resolve_enum_args(actual, &u_act),
        _ => ctx
          .resolve_struct_args(actual, &u_act)
          .or_else(|| ctx.resolve_enum_args(actual, &u_act)),
      };
      a_args
        .filter(|a| lenient || t_args.len() == a.len())
        .is_none_or(|a| bind_slice(t_args, &a, bindings))
    }
    (CalcitTypeAnnotation::Fn(ts), _) => ctx
      .resolve_fn(actual, &u_act)
      .filter(|a| lenient || ts.arg_types.len() == a.arg_types.len())
      .is_none_or(|a| {
        bind_slice(&ts.arg_types, &a.arg_types, bindings) && bind_generic_vars_with(ctx, &ts.return_type, &a.return_type, bindings)
      }),
    _ => true,
  }
}

/// Instantiate a polymorphic callback `poly` against an expected parameter signature,
/// using `bind_template` for generic template matching and `where_bounds_ok`
/// to verify instantiated `:where` constraints.
#[allow(clippy::too_many_arguments)]
pub(crate) fn instantiate_poly_fn_with(
  poly: &CalcitFnTypeAnnotation,
  expected: &CalcitFnTypeAnnotation,
  unsolved: &HashSet<String>,
  arg_slot: usize,
  allow_decode_dyn: bool,
  allow_unbound_cb_params: bool,
  bind_template: impl Fn(&CalcitTypeAnnotation, &Arc<CalcitTypeAnnotation>, &[Arc<str>], &mut TypeBindings) -> bool,
  where_bounds_ok: impl FnOnce(&[CalcitGenericBound], &TypeBindings) -> bool,
) -> Option<CalcitFnTypeAnnotation> {
  let (fresh_sig, fresh_names) = poly.freshen_generics(&format!("#cb{arg_slot}_"), false, false);
  let can_bind = |t: &CalcitTypeAnnotation| !mentions_any_type_var(t, unsolved) && (allow_decode_dyn || !t.contains_dynamic());
  let mut bindings = HashMap::new();
  for (idx, exp_p) in expected.arg_types.iter().enumerate() {
    if can_bind(exp_p) {
      let Some(tmpl) = fresh_sig.expected_arg_type(idx) else {
        break;
      };
      if !bind_template(tmpl, exp_p, &fresh_names, &mut bindings) {
        return None;
      }
    }
  }
  if can_bind(&expected.return_type)
    && !expected.return_type.is_any_enum_family()
    && !bind_template(&fresh_sig.return_type, &expected.return_type, &fresh_names, &mut bindings)
  {
    return None;
  }
  let fresh_set: HashSet<String> = fresh_names
    .iter()
    .map(|f| CalcitTypeAnnotation::canonical_type_var_name(f).to_owned())
    .collect();
  let mut inst = fresh_sig.substitute_types(&bindings, false);
  let unbound_p = !allow_unbound_cb_params
    && inst
      .arg_types
      .iter()
      .chain(&inst.rest_type)
      .any(|a| mentions_any_type_var(a, &fresh_set));
  if mentions_any_type_var(&inst.return_type, &fresh_set) || unbound_p || !where_bounds_ok(&fresh_sig.where_bounds, &bindings) {
    return None;
  }
  inst.generics = Arc::new(vec![]);
  inst.where_bounds = Arc::new(vec![]);
  Some(inst)
}

/// Synthesize the `Result<List<FsPath>, String>` return type for `&fs:read-dir`
/// from the supplied `result_def` and `path_def` nominal prototypes, parameterized
/// by namespace qualification and slot binding/verification callbacks.
/// Shared by preprocess (`infer_directory_result`), Typed IR (`infer_fs_read_dir_return_type`),
/// and CoreLint (`NativeFsReadDir`).
pub(crate) fn synthesize_fs_read_dir_type_with(
  result_def: &Arc<CalcitEnumDef>,
  path_def: &Arc<CalcitStructDef>,
  qualify: impl Fn(&Arc<CalcitTypeAnnotation>, &str) -> Arc<CalcitTypeAnnotation>,
  bind_and_check: impl Fn(&[(&Arc<CalcitTypeAnnotation>, &Arc<CalcitTypeAnnotation>)], &mut TypeBindings) -> bool,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if path_def.fields.len() != 1 || !path_def.where_bounds.is_empty() || !result_def.where_bounds().is_empty() {
    return None;
  }
  let text = Arc::new(CalcitTypeAnnotation::String);
  let raw_field = path_def.field_types.first()?;
  let field = match path_def.declaring_ns() {
    Some(ns) => qualify(raw_field, ns),
    None => raw_field.clone(),
  };
  let mut bindings = TypeBindings::new();
  if !bind_and_check(&[(&field, &text)], &mut bindings) {
    return None;
  }
  let path_instance = if path_def.generics.is_empty() {
    Arc::new(CalcitTypeAnnotation::struct_type(path_def.clone()))
  } else {
    let path_args = path_def
      .generics
      .iter()
      .map(|name| lookup_type_var_binding(&bindings, name).cloned())
      .collect::<Option<Vec<_>>>()?;
    Arc::new(CalcitTypeAnnotation::Struct(path_def.clone(), Arc::new(path_args)))
  };
  let children = Arc::new(CalcitTypeAnnotation::List(path_instance));
  bindings.clear();
  let mut variant_pairs: Vec<(Arc<CalcitTypeAnnotation>, Arc<CalcitTypeAnnotation>)> = Vec::with_capacity(2);
  for (tag, actual) in [("ok", children), ("err", text)] {
    let variant = result_def.find_variant_by_name(tag)?;
    let [raw_payload] = variant.payload_types() else {
      return None;
    };
    let payload = match result_def.declaring_ns() {
      Some(ns) => qualify(raw_payload, ns),
      None => raw_payload.clone(),
    };
    variant_pairs.push((payload, actual));
  }
  let pair_refs: Vec<(&Arc<CalcitTypeAnnotation>, &Arc<CalcitTypeAnnotation>)> = variant_pairs.iter().map(|(p, a)| (p, a)).collect();
  if !bind_and_check(&pair_refs, &mut bindings) {
    return None;
  }
  if result_def.generics().is_empty() {
    Some(Arc::new(CalcitTypeAnnotation::enum_type(result_def.clone())))
  } else {
    let result_args = result_def
      .generics()
      .iter()
      .map(|name| lookup_type_var_binding(&bindings, name).cloned())
      .collect::<Option<Vec<_>>>()?;
    Some(Arc::new(CalcitTypeAnnotation::Enum(result_def.clone(), Arc::new(result_args))))
  }
}

struct FsPrototypeBindCtx;

impl GenericBindContext for FsPrototypeBindCtx {
  fn unfold_template(&self, ty: &CalcitTypeAnnotation) -> Arc<CalcitTypeAnnotation> {
    Arc::new(ty.clone())
  }
  fn unfold_actual(&self, ty: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
    ty.clone()
  }
  fn resolve_struct_args(
    &self,
    _raw_actual: &Arc<CalcitTypeAnnotation>,
    unfolded_actual: &Arc<CalcitTypeAnnotation>,
  ) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
    match unfolded_actual.as_ref() {
      CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => Some(args.as_ref().clone()),
      _ => None,
    }
  }
  fn resolve_enum_args(
    &self,
    _raw_actual: &Arc<CalcitTypeAnnotation>,
    unfolded_actual: &Arc<CalcitTypeAnnotation>,
  ) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
    match unfolded_actual.as_ref() {
      CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => Some(args.as_ref().clone()),
      _ => None,
    }
  }
  fn resolve_fn(
    &self,
    _raw_actual: &Arc<CalcitTypeAnnotation>,
    unfolded_actual: &Arc<CalcitTypeAnnotation>,
  ) -> Option<Arc<CalcitFnTypeAnnotation>> {
    unfolded_actual.resolve_to_fn()
  }
  fn merge_binding(
    &self,
    existing: &Arc<CalcitTypeAnnotation>,
    actual: &Arc<CalcitTypeAnnotation>,
  ) -> Option<Arc<CalcitTypeAnnotation>> {
    if existing == actual {
      Some(existing.clone())
    } else if matches!(existing.as_ref(), CalcitTypeAnnotation::Never) {
      Some(actual.clone())
    } else if matches!(actual.as_ref(), CalcitTypeAnnotation::Never) {
      Some(existing.clone())
    } else {
      None
    }
  }
  fn should_bind_var(&self, _name: &str) -> bool {
    true
  }
  fn skip_dynamic_actual(&self) -> bool {
    true
  }
  fn lenient_container_match(&self) -> bool {
    true
  }
}

fn fs_read_dir_slot_accepts(expected: &CalcitTypeAnnotation, actual: &CalcitTypeAnnotation) -> bool {
  if expected == actual || matches!(expected, CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Any) {
    return true;
  }
  match (expected, actual) {
    (CalcitTypeAnnotation::List(e_elem), CalcitTypeAnnotation::List(a_elem)) => {
      fs_read_dir_slot_accepts(e_elem.as_ref(), a_elem.as_ref())
    }
    (CalcitTypeAnnotation::Struct(e_def, e_args), CalcitTypeAnnotation::Struct(a_def, a_args)) => {
      (Arc::ptr_eq(e_def, a_def) || e_def.name == a_def.name)
        && e_args.len() == a_args.len()
        && e_args
          .iter()
          .zip(a_args.iter())
          .all(|(e, a)| fs_read_dir_slot_accepts(e.as_ref(), a.as_ref()))
    }
    (CalcitTypeAnnotation::TypeRef(e_name, e_args), CalcitTypeAnnotation::Struct(a_def, a_args)) => {
      (a_def.definition_ref.as_deref() == Some(e_name.as_ref()) || a_def.name.ref_str() == e_name.as_ref())
        && e_args.len() == a_args.len()
        && e_args
          .iter()
          .zip(a_args.iter())
          .all(|(e, a)| fs_read_dir_slot_accepts(e.as_ref(), a.as_ref()))
    }
    _ => false,
  }
}

/// Cache-free prototype synthesis for `&fs:read-dir` given already-unfolded
/// `(result_proto, path_proto)` annotations.
pub(crate) fn synthesize_fs_read_dir_type_from_prototypes(
  result_ty: &Arc<CalcitTypeAnnotation>,
  path_ty: &Arc<CalcitTypeAnnotation>,
  qualify: impl Fn(&Arc<CalcitTypeAnnotation>, &str) -> Arc<CalcitTypeAnnotation>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let (CalcitTypeAnnotation::EnumDef(result_def) | CalcitTypeAnnotation::Enum(result_def, _)) = result_ty.as_ref() else {
    return None;
  };
  let (CalcitTypeAnnotation::StructDef(path_def) | CalcitTypeAnnotation::Struct(path_def, _)) = path_ty.as_ref() else {
    return None;
  };
  synthesize_fs_read_dir_type_with(result_def, path_def, qualify, |pairs, bindings| {
    for (tmpl, actual) in pairs {
      let _ = bind_generic_vars_with(&FsPrototypeBindCtx, tmpl.as_ref(), actual, bindings);
    }
    pairs.iter().all(|(tmpl, actual)| {
      let substituted = CalcitTypeAnnotation::subst_type_vars_opt(tmpl, bindings);
      fs_read_dir_slot_accepts(substituted.as_ref(), actual.as_ref())
    })
  })
}

pub(in super::super) fn type_variable_names(types: &[Arc<CalcitTypeAnnotation>]) -> HashSet<Arc<str>> {
  collect_type_variable_names(types, false)
}

pub(crate) fn free_type_variable_names(types: &[Arc<CalcitTypeAnnotation>]) -> Vec<Arc<str>> {
  let mut names = collect_type_variable_names(types, true).into_iter().collect::<Vec<_>>();
  names.sort();
  names
}

/// Recover lexical variables from checked locals, including captures of zero-argument closures.
/// Nested definitions own their parameter scopes and must not contribute binder names.
pub(crate) fn lexical_type_variables_in_forms<'a>(forms: impl IntoIterator<Item = &'a Calcit>) -> Vec<Arc<str>> {
  let mut pending = forms.into_iter().collect::<Vec<_>>();
  let mut types = vec![];
  while let Some(form) = pending.pop() {
    match form {
      Calcit::Local(local) => types.push(local.type_info.clone()),
      Calcit::List(items) => {
        if matches!(
          items.first(),
          Some(Calcit::Syntax(
            CalcitSyntax::Defn | CalcitSyntax::Defmacro | CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport,
            _
          ))
        ) {
          continue;
        }
        pending.extend(items.iter());
      }
      _ => {}
    }
  }
  free_type_variable_names(&types)
}

pub(in super::super) fn collect_type_variable_names(types: &[Arc<CalcitTypeAnnotation>], free_only: bool) -> HashSet<Arc<str>> {
  fn walk(annotation: &CalcitTypeAnnotation, free_only: bool, bound: &HashSet<Arc<str>>, names: &mut HashSet<Arc<str>>) {
    match annotation {
      CalcitTypeAnnotation::TypeVar(name) => {
        if !bound.contains(name) {
          names.insert(Arc::clone(name));
        }
      }
      CalcitTypeAnnotation::TypeRef(_, args)
      | CalcitTypeAnnotation::Struct(_, args)
      | CalcitTypeAnnotation::Enum(_, args)
      | CalcitTypeAnnotation::Tuple(args) => {
        for ty in args.iter() {
          walk(ty, free_only, bound, names);
        }
      }
      CalcitTypeAnnotation::List(inner)
      | CalcitTypeAnnotation::Set(inner)
      | CalcitTypeAnnotation::Ref(inner, _)
      | CalcitTypeAnnotation::BufList(inner)
      | CalcitTypeAnnotation::Nullable(inner)
      | CalcitTypeAnnotation::JsPromise(inner)
      | CalcitTypeAnnotation::Variadic(inner) => walk(inner, free_only, bound, names),
      CalcitTypeAnnotation::AssocType(base, _, args) => {
        walk(base, free_only, bound, names);
        for ty in args.iter() {
          walk(ty, free_only, bound, names);
        }
      }
      CalcitTypeAnnotation::Map(key, value) => {
        walk(key, free_only, bound, names);
        walk(value, free_only, bound, names);
      }
      CalcitTypeAnnotation::Fn(signature) => {
        let mut owned_bound;
        let active_bound = if free_only && !signature.generics.is_empty() {
          owned_bound = bound.clone();
          owned_bound.extend(signature.generics.iter().cloned());
          &owned_bound
        } else {
          bound
        };
        for ty in signature.arg_types.iter() {
          walk(ty, free_only, active_bound, names);
        }
        walk(&signature.return_type, free_only, active_bound, names);
        if let Some(guard) = &signature.guard {
          walk(guard, free_only, active_bound, names);
        }
        if let Some(rest) = &signature.rest_type {
          walk(rest, free_only, active_bound, names);
        }
        for case in signature.cases.iter() {
          walk(&CalcitTypeAnnotation::Fn(case.clone()), free_only, bound, names);
        }
      }
      _ => {}
    }
  }

  let mut names = HashSet::new();
  let empty_bound = HashSet::new();
  for ty in types {
    walk(ty, free_only, &empty_bound, &mut names);
  }
  names
}

/// Qualify declaration-owned type references in `owner_ns` when present and
/// substitute nominal generic `bindings`.
pub(crate) fn instantiate_nominal_member_type(
  owner_ns: Option<&str>,
  raw_tmpl: &Arc<CalcitTypeAnnotation>,
  bindings: &TypeBindings,
  qualify: impl FnOnce(&Arc<CalcitTypeAnnotation>, &str) -> Arc<CalcitTypeAnnotation>,
) -> Arc<CalcitTypeAnnotation> {
  let qualified = match owner_ns.filter(|ns| !ns.is_empty()) {
    Some(ns) => qualify(raw_tmpl, ns),
    None => raw_tmpl.clone(),
  };
  CalcitTypeAnnotation::subst_type_vars_opt(&qualified, bindings)
}

/// Materialize applied generic arguments from `bindings`, defaulting unbound
/// slots to `Dynamic` when `fallback_dynamic` matches or `Never` otherwise.
pub(crate) fn finalize_nominal_generic_args(
  generics: &[Arc<str>],
  bindings: &TypeBindings,
  fallback_dynamic: impl Fn(&Arc<str>, &str) -> bool,
) -> Vec<Arc<CalcitTypeAnnotation>> {
  generics
    .iter()
    .map(|g| {
      bindings.get(g).cloned().unwrap_or_else(|| {
        let bare = source_type_variable(g).trim_start_matches('\'');
        if fallback_dynamic(g, bare) {
          crate::calcit::DYNAMIC_TYPE.clone()
        } else {
          Arc::new(CalcitTypeAnnotation::Never)
        }
      })
    })
    .collect()
}
