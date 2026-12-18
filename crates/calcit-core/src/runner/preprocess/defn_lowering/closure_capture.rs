//! Closure capture analysis for `:pass` callbacks and generated `hint-fn` lowering.

use super::super::*;

// Preserve both lexical binders and nominal declaration provenance on replay.
pub(in super::super) fn annotation_contains_pass_callback_inner(
  annotation: &CalcitTypeAnnotation,
  file_ns: &str,
  depth: usize,
) -> bool {
  if depth > 16 {
    return false;
  }
  match annotation {
    CalcitTypeAnnotation::Fn(signature) => {
      signature.is_pass_callback() || annotation_contains_pass_callback_inner(signature.return_type.as_ref(), file_ns, depth + 1)
    }
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Variadic(inner)
    | CalcitTypeAnnotation::Nullable(inner) => annotation_contains_pass_callback_inner(inner.as_ref(), file_ns, depth + 1),
    CalcitTypeAnnotation::Map(key, value) => {
      annotation_contains_pass_callback_inner(key.as_ref(), file_ns, depth + 1)
        || annotation_contains_pass_callback_inner(value.as_ref(), file_ns, depth + 1)
    }
    CalcitTypeAnnotation::Tuple(items) => items
      .iter()
      .any(|item| annotation_contains_pass_callback_inner(item.as_ref(), file_ns, depth + 1)),
    CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::Enum(_, args) => args
      .iter()
      .any(|arg| annotation_contains_pass_callback_inner(arg.as_ref(), file_ns, depth + 1)),
    CalcitTypeAnnotation::TypeRef(_, args) => {
      if args
        .iter()
        .any(|arg| annotation_contains_pass_callback_inner(arg.as_ref(), file_ns, depth + 1))
      {
        return true;
      }
      let qualified = resolve_namespace_type_refs_for_body(Arc::new(annotation.clone()), file_ns);
      qualified.resolve_to_fn().is_some_and(|signature| {
        signature.is_pass_callback() || annotation_contains_pass_callback_inner(signature.return_type.as_ref(), file_ns, depth + 1)
      })
    }
    CalcitTypeAnnotation::TypeSlot(name) => calcit::resolve_type_slot(name)
      .is_some_and(|resolved| annotation_contains_pass_callback_inner(resolved.as_ref(), file_ns, depth + 1)),
    _ => false,
  }
}

pub(in super::super) fn annotation_contains_pass_callback(annotation: &CalcitTypeAnnotation, file_ns: &str) -> bool {
  annotation_contains_pass_callback_inner(annotation, file_ns, 0)
}

pub(in super::super) fn collect_pattern_local_names(pattern: &Calcit, out: &mut HashSet<Arc<str>>) {
  let mut pending = vec![pattern];
  while let Some(node) = pending.pop() {
    match node {
      Calcit::Local(local) => {
        out.insert(local.sym.clone());
      }
      Calcit::List(items) => pending.extend(items.iter()),
      _ => {}
    }
  }
}

pub(in super::super) fn expr_captures_pass_binding(
  expr: &Calcit,
  bound_names: &HashSet<Arc<str>>,
  outer_scope_types: &ScopeTypes,
  file_ns: &str,
) -> bool {
  match expr {
    Calcit::Local(local) => {
      if bound_names.contains(&local.sym) {
        return false;
      }
      if outer_scope_types
        .get(&local.sym)
        .is_some_and(|annotation| annotation_contains_pass_callback(annotation.as_ref(), file_ns))
      {
        return true;
      }
      !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic)
        && annotation_contains_pass_callback(local.type_info.as_ref(), file_ns)
    }
    Calcit::Symbol { sym, .. } => {
      !bound_names.contains(sym)
        && outer_scope_types
          .get(sym)
          .is_some_and(|annotation| annotation_contains_pass_callback(annotation.as_ref(), file_ns))
    }
    Calcit::List(items) => {
      if matches!(items.call_kind(), CalcitCallKind::TypedFnHint(_, _))
        || matches!(
          items.first(),
          Some(Calcit::Syntax(
            CalcitSyntax::Quote | CalcitSyntax::HintFn | CalcitSyntax::AssertType,
            _
          ))
        )
      {
        return false;
      }
      match items.first() {
        Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) if items.len() >= 3 => {
          let mut inner_bound = bound_names.clone();
          if let Some(Calcit::List(binding)) = items.get(1) {
            if let Some(init) = binding.get(1)
              && expr_captures_pass_binding(init, bound_names, outer_scope_types, file_ns)
            {
              return true;
            }
            if let Some(Calcit::Local(local)) = binding.first() {
              inner_bound.insert(local.sym.clone());
            }
          }
          items
            .iter()
            .skip(2)
            .any(|item| expr_captures_pass_binding(item, &inner_bound, outer_scope_types, file_ns))
        }
        Some(Calcit::Syntax(CalcitSyntax::Match, _)) => {
          if let Some(scrutinee) = items.get(1)
            && expr_captures_pass_binding(scrutinee, bound_names, outer_scope_types, file_ns)
          {
            return true;
          }
          if let Some(branches) = type_inference::preprocessed_match_branches(items) {
            branches.into_iter().any(|(pattern, body)| {
              let mut branch_bound = bound_names.clone();
              collect_pattern_local_names(pattern, &mut branch_bound);
              expr_captures_pass_binding(body, &branch_bound, outer_scope_types, file_ns)
            })
          } else {
            items
              .iter()
              .skip(2)
              .any(|item| expr_captures_pass_binding(item, bound_names, outer_scope_types, file_ns))
          }
        }
        Some(Calcit::Syntax(CalcitSyntax::Defn | CalcitSyntax::Defmacro, _)) => {
          let mut inner_bound = bound_names.clone();
          if let Some(Calcit::List(params)) = items.get(2) {
            for param in params.iter() {
              if let Calcit::Local(local) = param {
                inner_bound.insert(local.sym.clone());
              }
            }
          }
          items
            .iter()
            .skip(3)
            .any(|item| expr_captures_pass_binding(item, &inner_bound, outer_scope_types, file_ns))
        }
        _ => items
          .iter()
          .any(|item| expr_captures_pass_binding(item, bound_names, outer_scope_types, file_ns)),
      }
    }
    _ => false,
  }
}

pub(in super::super) fn captures_pass_binding(
  params: &[Calcit],
  body: &[Calcit],
  outer_scope_types: &ScopeTypes,
  file_ns: &str,
) -> bool {
  let mut bound_names = HashSet::new();
  for param in params {
    if let Calcit::Local(local) = param {
      bound_names.insert(local.sym.clone());
    }
  }
  body
    .iter()
    .any(|item| expr_captures_pass_binding(item, &bound_names, outer_scope_types, file_ns))
}

pub(in super::super) fn checked_function_hint(
  items: Vec<Calcit>,
  signature: Arc<CalcitFnTypeAnnotation>,
  generated: bool,
  declaring_ns: &str,
  lexical_types: &ScopeTypes,
) -> Calcit {
  let captured = resolve_local_type_refs_for_body(Arc::new(CalcitTypeAnnotation::Fn(signature)), lexical_types);
  let qualified = resolve_namespace_type_refs_for_body(captured, declaring_ns);
  let CalcitTypeAnnotation::Fn(signature) = qualified.as_ref() else {
    unreachable!("qualifying function references preserves its annotation kind")
  };
  Calcit::from(CalcitList::executable(
    items,
    CalcitCallKind::TypedFnHint(signature.clone(), generated),
  ))
}

/// Build the generated callable schema for a contextual callback or macro-generated function.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_generated_fn_schema(
  def_schema: &CalcitTypeAnnotation,
  strict_generated_by_macro: bool,
  infer_contextual_callback: bool,
  check_contextual_return: bool,
  open_contextual_output: Option<&Arc<CalcitTypeAnnotation>>,
  expected_fn_schema: Option<&Arc<CalcitFnTypeAnnotation>>,
  effective_fn_schema: Option<&Arc<CalcitFnTypeAnnotation>>,
  detected_return_type: &Arc<CalcitTypeAnnotation>,
  prev_features: Option<&Arc<HashSet<EdnTag>>>,
) -> Option<Arc<CalcitFnTypeAnnotation>> {
  if !matches!(def_schema, CalcitTypeAnnotation::Dynamic) || !(strict_generated_by_macro || infer_contextual_callback) {
    return None;
  }
  effective_fn_schema.map(|schema| {
    let mut schema = schema.as_ref().to_owned();
    // An unresolved output slot is not evidence of a concrete result.
    // Keep explicit open returns instead of leaking temporary variables
    // into the generated callable contract.
    // Keep a zero-argument captured lexical binder rigid when it is not
    // owned by the callee. For callee-owned output slots, retain the
    // callback's independently inferred result so the enclosing call
    // can compare sibling callbacks and ordinary arguments.
    let return_is_output_only = open_contextual_output.is_none()
      && infer_contextual_callback
      && expected_fn_schema.is_some_and(|expected| {
        expected.arg_types.is_empty() && expected.rest_type.is_none() && schema.return_type.contains_type_var()
      });
    if !return_is_output_only
      && (!check_contextual_return || matches!(schema.return_type.as_ref(), CalcitTypeAnnotation::Dynamic))
      && (!matches!(detected_return_type.as_ref(), CalcitTypeAnnotation::Dynamic) || schema.return_type.contains_type_var())
    {
      schema.return_type = detected_return_type.clone();
    }
    if (strict_generated_by_macro || infer_contextual_callback)
      && let Some(parent) = prev_features
    {
      // Only lexical capabilities such as `:js-ffi` are inherited. The
      // effect features `:state` / `:io` of an unannotated lambda belong
      // to the enclosing definition; putting them on the lambda's type
      // would reject it from callback slots that do not run effects (#2726).
      schema.features = Arc::new(
        schema
          .features
          .iter()
          .chain(
            parent
              .iter()
              .filter(|feature| !matches!(feature.ref_str(), "state" | "io" | crate::calcit::PASS_EFFECTS_FEATURE)),
          )
          .cloned()
          .collect(),
      );
    }
    Arc::new(schema)
  })
}

/// Propagate the `:pass` effect feature onto nested lambda schemas/hints when
/// the lambda captures a `:pass`-annotated binding from an enclosing scope.
#[allow(clippy::too_many_arguments)]
pub(super) fn propagate_captured_pass_feature(
  zs: &[Calcit],
  processed_body: &mut [Calcit],
  xs: &mut FingerVec<Calcit>,
  effective_fn_schema: &mut Option<Arc<CalcitFnTypeAnnotation>>,
  generated_fn_schema: &mut Option<Arc<CalcitFnTypeAnnotation>>,
  detected_return_type: &Arc<CalcitTypeAnnotation>,
  file_ns: &str,
  outer_scope_types: &ScopeTypes,
) {
  let pass_tag = EdnTag::from(crate::calcit::PASS_EFFECTS_FEATURE);
  let with_pass_feature = |signature: &CalcitFnTypeAnnotation| {
    let mut updated = signature.clone();
    let mut features = updated.features.as_ref().clone();
    features.insert(pass_tag.clone());
    updated.features = Arc::new(features);
    Arc::new(updated)
  };
  let mut updated_existing_hint = false;
  let update_typed_hint = |form: &mut Calcit, updated_flag: &mut bool| {
    if let Calcit::List(items) = form
      && let CalcitCallKind::TypedFnHint(signature, generated) = items.call_kind()
    {
      *updated_flag = true;
      let updated = with_pass_feature(signature);
      *form = checked_function_hint(
        vec![Calcit::Syntax(CalcitSyntax::HintFn, Arc::from(file_ns)), updated.to_schema_calcit()],
        updated,
        *generated,
        file_ns,
        outer_scope_types,
      );
    }
  };
  for form in processed_body.iter_mut() {
    update_typed_hint(form, &mut updated_existing_hint);
  }
  let mut updated_xs = vec![];
  for form in xs.iter() {
    let mut next = form.clone();
    update_typed_hint(&mut next, &mut updated_existing_hint);
    updated_xs.push(next);
  }
  *xs = FingerVec::from(updated_xs);
  if let Some(signature) = effective_fn_schema.as_ref() {
    *effective_fn_schema = Some(with_pass_feature(signature));
  }
  if let Some(schema) = generated_fn_schema.as_ref() {
    *generated_fn_schema = Some(with_pass_feature(schema));
  } else if !updated_existing_hint {
    let param_list = CalcitList::from(zs);
    let shape = analyze_def_schema_param_shape(&param_list);
    let fixed_count = shape.required + shape.optional;
    let arg_types = vec![calcit::DYNAMIC_TYPE.clone(); fixed_count];
    let rest_type = shape.has_rest.then(|| calcit::DYNAMIC_TYPE.clone());
    let runtime_arity = (shape.optional > 0 && shape.errors.is_empty()).then_some(calcit::ProcArity {
      min: shape.required,
      max: (!shape.has_rest).then_some(fixed_count),
    });
    let mut features = HashSet::new();
    features.insert(pass_tag);
    *generated_fn_schema = Some(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types,
      return_type: detected_return_type.clone(),
      fn_kind: SchemaKind::Fn,
      rest_type,
      features: Arc::new(features),
    }));
  }
}
