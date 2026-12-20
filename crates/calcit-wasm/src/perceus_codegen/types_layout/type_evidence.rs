//! Type extraction, evidence merging, ownership classification, and effective expression type resolution.

use super::super::*;

pub(crate) fn extract_applied_type_args(ty: &CalcitTypeAnnotation) -> Vec<Arc<CalcitTypeAnnotation>> {
  if let Some(expanded) = unwrap_schema_alias(ty) {
    return extract_applied_type_args(expanded.as_ref());
  }
  match ty {
    CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => {
      args.as_ref().clone()
    }
    _ => Vec::new(),
  }
}

pub(crate) fn extract_list_elem_type(ty: &CalcitTypeAnnotation) -> Option<Arc<CalcitTypeAnnotation>> {
  match ty {
    CalcitTypeAnnotation::List(elem) => Some(elem.clone()),
    CalcitTypeAnnotation::Tuple(slots) => CalcitTypeAnnotation::homogeneous_tuple_item(slots).cloned(),
    CalcitTypeAnnotation::TypeRef(..) => unwrap_schema_alias(ty).and_then(|r| extract_list_elem_type(r.as_ref())),
    _ => None,
  }
}

pub(crate) fn extract_set_elem_type(ty: &CalcitTypeAnnotation) -> Option<Arc<CalcitTypeAnnotation>> {
  match ty {
    CalcitTypeAnnotation::Set(elem) => Some(elem.clone()),
    CalcitTypeAnnotation::TypeRef(..) => unwrap_schema_alias(ty).and_then(|r| extract_set_elem_type(r.as_ref())),
    _ => None,
  }
}

pub(crate) fn extract_map_kv_types(ty: &CalcitTypeAnnotation) -> Option<(Arc<CalcitTypeAnnotation>, Arc<CalcitTypeAnnotation>)> {
  match ty {
    CalcitTypeAnnotation::Map(k, v) => Some((k.clone(), v.clone())),
    CalcitTypeAnnotation::TypeRef(..) => unwrap_schema_alias(ty).and_then(|r| extract_map_kv_types(r.as_ref())),
    _ => None,
  }
}

pub(in crate::perceus_codegen) fn extract_ref_payload_type(ty: &CalcitTypeAnnotation) -> Option<Arc<CalcitTypeAnnotation>> {
  match ty {
    CalcitTypeAnnotation::Ref(inner, _) => Some(inner.clone()),
    CalcitTypeAnnotation::TypeRef(..) => unwrap_schema_alias(ty).and_then(|r| extract_ref_payload_type(r.as_ref())),
    _ => None,
  }
}

pub(in crate::perceus_codegen) fn merge_type_arg_slices(
  a_args: &[Arc<CalcitTypeAnnotation>],
  b_args: &[Arc<CalcitTypeAnnotation>],
) -> Vec<Arc<CalcitTypeAnnotation>> {
  let len = a_args.len().max(b_args.len());
  (0..len)
    .map(|i| match (a_args.get(i), b_args.get(i)) {
      (Some(a), Some(b)) => merge_type_evidence(a, b),
      (Some(a), None) => a.clone(),
      (None, Some(b)) => b.clone(),
      (None, None) => Arc::new(CalcitTypeAnnotation::Dynamic),
    })
    .collect()
}

/// Merge concrete generic type evidence across two operands or branches (e.g.
/// `Option<Never>` from `None` and `Option<String>` from `Some |hi`, `List<Never>`
/// from `([])` and `List<String>`, or `Result<Point, Never>` and `Result<Never, String>`).
pub(in crate::perceus_codegen) fn merge_type_evidence(
  lhs: &Arc<CalcitTypeAnnotation>,
  rhs: &Arc<CalcitTypeAnnotation>,
) -> Arc<CalcitTypeAnnotation> {
  let lhs_exp = unwrap_schema_alias(lhs.as_ref()).unwrap_or_else(|| lhs.clone());
  let rhs_exp = unwrap_schema_alias(rhs.as_ref()).unwrap_or_else(|| rhs.clone());
  let lhs = &lhs_exp;
  let rhs = &rhs_exp;
  match (lhs.as_ref(), rhs.as_ref()) {
    (
      CalcitTypeAnnotation::Never
      | CalcitTypeAnnotation::Dynamic
      | CalcitTypeAnnotation::TypeVar(_)
      | CalcitTypeAnnotation::AssocType(_, _, _),
      _,
    ) => rhs.clone(),
    (
      _,
      CalcitTypeAnnotation::Never
      | CalcitTypeAnnotation::Dynamic
      | CalcitTypeAnnotation::TypeVar(_)
      | CalcitTypeAnnotation::AssocType(_, _, _),
    ) => lhs.clone(),
    (CalcitTypeAnnotation::List(_), CalcitTypeAnnotation::Tuple(_)) => rhs.clone(),
    (CalcitTypeAnnotation::Tuple(_), CalcitTypeAnnotation::List(_)) => lhs.clone(),
    (CalcitTypeAnnotation::Tuple(a), CalcitTypeAnnotation::Tuple(b)) => {
      Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(merge_type_arg_slices(a, b))))
    }
    (CalcitTypeAnnotation::List(a), CalcitTypeAnnotation::List(b)) => Arc::new(CalcitTypeAnnotation::List(merge_type_evidence(a, b))),
    (CalcitTypeAnnotation::Set(a), CalcitTypeAnnotation::Set(b)) => Arc::new(CalcitTypeAnnotation::Set(merge_type_evidence(a, b))),
    (CalcitTypeAnnotation::Map(ka, va), CalcitTypeAnnotation::Map(kb, vb)) => {
      Arc::new(CalcitTypeAnnotation::Map(merge_type_evidence(ka, kb), merge_type_evidence(va, vb)))
    }
    (CalcitTypeAnnotation::Enum(def, a_args), CalcitTypeAnnotation::Enum(_, b_args) | CalcitTypeAnnotation::TypeRef(_, b_args)) => {
      Arc::new(CalcitTypeAnnotation::Enum(
        def.clone(),
        Arc::new(merge_type_arg_slices(a_args, b_args)),
      ))
    }
    (CalcitTypeAnnotation::Struct(def, a_args), CalcitTypeAnnotation::Struct(_, b_args) | CalcitTypeAnnotation::TypeRef(_, b_args)) => {
      Arc::new(CalcitTypeAnnotation::Struct(
        def.clone(),
        Arc::new(merge_type_arg_slices(a_args, b_args)),
      ))
    }
    (CalcitTypeAnnotation::TypeRef(..), CalcitTypeAnnotation::Struct(_, b_args) | CalcitTypeAnnotation::Enum(_, b_args))
      if b_args.is_empty() =>
    {
      rhs.clone()
    }
    (CalcitTypeAnnotation::TypeRef(_, a_args), CalcitTypeAnnotation::Struct(def, b_args)) => Arc::new(CalcitTypeAnnotation::Struct(
      def.clone(),
      Arc::new(merge_type_arg_slices(a_args, b_args)),
    )),
    (CalcitTypeAnnotation::TypeRef(name, a_args), CalcitTypeAnnotation::TypeRef(_, b_args) | CalcitTypeAnnotation::Enum(_, b_args)) => {
      Arc::new(CalcitTypeAnnotation::TypeRef(
        name.clone(),
        Arc::new(merge_type_arg_slices(a_args, b_args)),
      ))
    }
    (CalcitTypeAnnotation::Fn(fa), CalcitTypeAnnotation::Fn(fb)) => {
      let mut merged = fa.as_ref().clone();
      merged.arg_types = merge_type_arg_slices(&fa.arg_types, &fb.arg_types);
      merged.return_type = merge_type_evidence(&fa.return_type, &fb.return_type);
      if merged.rest_type.is_none() {
        merged.rest_type.clone_from(&fb.rest_type);
      }
      Arc::new(CalcitTypeAnnotation::Fn(Arc::new(merged)))
    }
    _ => lhs.clone(),
  }
}

pub(in crate::perceus_codegen) fn contains_incomplete_type_slot(ty: &CalcitTypeAnnotation) -> bool {
  match ty {
    CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::Never | CalcitTypeAnnotation::Dynamic => true,
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Nullable(inner) => contains_incomplete_type_slot(inner.as_ref()),
    CalcitTypeAnnotation::Map(k, v) => contains_incomplete_type_slot(k.as_ref()) || contains_incomplete_type_slot(v.as_ref()),
    CalcitTypeAnnotation::Enum(_, args)
    | CalcitTypeAnnotation::Struct(_, args)
    | CalcitTypeAnnotation::TypeRef(_, args)
    | CalcitTypeAnnotation::Tuple(args) => args.iter().any(|a| contains_incomplete_type_slot(a.as_ref())),
    CalcitTypeAnnotation::Fn(sig) => {
      sig.arg_types.iter().any(|a| contains_incomplete_type_slot(a.as_ref())) || contains_incomplete_type_slot(sig.return_type.as_ref())
    }
    _ => false,
  }
}

pub(crate) type LocalEffTypeMap = HashMap<PerceusLocal, Vec<Arc<CalcitTypeAnnotation>>>;

pub(crate) fn resolve_union_def(ty: &CalcitTypeAnnotation) -> Option<Arc<calcit_core::calcit::CalcitUnionDef>> {
  if let Some(expanded) = unwrap_schema_alias(ty) {
    return resolve_union_def(expanded.as_ref());
  }
  match ty {
    CalcitTypeAnnotation::Union(u) => Some(u.clone()),
    _ => ty.resolve_to_union(),
  }
}

pub(crate) fn classify_ownership(ty: &CalcitTypeAnnotation) -> RcOwnershipClass {
  if let Some(expanded) = unwrap_schema_alias(ty) {
    return classify_ownership(expanded.as_ref());
  }
  raw_classify_ownership(ty)
}

pub(crate) fn effective_ownership(raw: RcOwnershipClass, eff_ty: &CalcitTypeAnnotation) -> RcOwnershipClass {
  let eff_own = classify_ownership(eff_ty);
  if eff_own.is_scalar() && !matches!(eff_ty, CalcitTypeAnnotation::Never) {
    RcOwnershipClass::UnboxedScalar
  } else if raw.is_heap_managed() {
    RcOwnershipClass::HeapManaged
  } else {
    eff_own
  }
}

pub(in crate::perceus_codegen) fn is_result_type_annotation(ty: &CalcitTypeAnnotation) -> bool {
  match ty {
    CalcitTypeAnnotation::TypeRef(name, _) => matches!(name.trim_start_matches('\''), "calcit.core/Result" | "Result"),
    CalcitTypeAnnotation::Enum(def, _) => {
      matches!(def.name().ref_str(), "calcit.core/Result" | "Result")
    }
    _ => false,
  }
}

pub(crate) fn resolve_enum_variant_payload_type(
  enum_def: Option<&Arc<CalcitEnumDef>>,
  scrut_ty: &CalcitTypeAnnotation,
  tag: &EdnTag,
  variant_index: Option<usize>,
  payload_idx: usize,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let applied = extract_applied_type_args(scrut_ty);
  if scrut_ty.is_option_type() {
    return (tag.ref_str() == "some" && payload_idx == 0)
      .then(|| applied.first().cloned())
      .flatten();
  }
  if is_result_type_annotation(scrut_ty) && payload_idx == 0 {
    return match tag.ref_str() {
      "ok" => applied.first().cloned(),
      "err" => applied.get(1).cloned(),
      _ => None,
    };
  }
  let def = enum_def.cloned().or_else(|| match scrut_ty {
    CalcitTypeAnnotation::Enum(d, _) => Some(d.clone()),
    _ => None,
  })?;
  let variant = variant_index
    .and_then(|idx| def.variants().get(idx))
    .filter(|v| v.tag == *tag)
    .or_else(|| def.variants().iter().find(|v| v.tag == *tag))?;
  let raw_pt = variant.payload_types.get(payload_idx)?;
  if def.generics().is_empty() || applied.is_empty() {
    Some(raw_pt.clone())
  } else {
    let mut bindings = HashMap::new();
    for (g, arg) in def.generics().iter().zip(applied.iter()) {
      bindings.insert(g.clone(), arg.clone());
    }
    Some(raw_pt.substitute_type_vars(&bindings))
  }
}

pub(in crate::perceus_codegen) fn extract_literal_tag(mut expr: &PerceusExpr) -> Option<&EdnTag> {
  loop {
    match &expr.kind {
      PerceusExprKind::Dup { body, .. } | PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } => expr = body,
      PerceusExprKind::Literal(TypedLiteral::Tag(tag)) => return Some(tag),
      _ => return None,
    }
  }
}

pub(in crate::perceus_codegen) fn resolve_struct_field_eff_type(
  target_ty: &CalcitTypeAnnotation,
  field_name: &str,
  field_index: Option<usize>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if let Some(expanded) = unwrap_schema_alias(target_ty) {
    return resolve_struct_field_eff_type(expanded.as_ref(), field_name, field_index);
  }
  let tmpl = if let Some(def) = target_ty.resolve_to_struct() {
    StructTemplate::from_def(&def, None)
  } else if let CalcitTypeAnnotation::TypeRef(name, _) = target_ty {
    let stripped = name.trim_start_matches('\'').trim_start_matches(':');
    StructTemplate::builtin_core_struct(stripped)?
  } else {
    return None;
  };
  let applied = extract_applied_type_args(target_ty);
  let field_spec = field_index
    .and_then(|idx| tmpl.fields.get(idx))
    .filter(|f| f.tag.ref_str() == field_name)
    .or_else(|| tmpl.fields.iter().find(|f| f.tag.ref_str() == field_name))?;
  if tmpl.generics.is_empty() || applied.is_empty() {
    Some(field_spec.ty.clone())
  } else {
    let mut bindings = HashMap::new();
    for (g, arg) in tmpl.generics.iter().zip(applied.iter()) {
      bindings.insert(g.clone(), arg.clone());
    }
    Some(field_spec.ty.substitute_type_vars(&bindings))
  }
}

/// Refine an expression's effective type using scoped local type evidence when
/// `expr.ty` (produced by `TypedIR` lowering) still contains an incomplete slot
/// (`Never`, `TypeVar`, or `Dynamic`) — e.g. across `Let`/`Match`/`If`/`Lambda`
/// bindings, container literals, or `DynTrait`/field/map-key projections.
/// Core function, method, and proc return types are already resolved in `TypedIR`.
pub(crate) fn resolve_effective_expr_type(expr: &PerceusExpr, local_types: &mut LocalEffTypeMap) -> Arc<CalcitTypeAnnotation> {
  if let PerceusExprKind::Local { sym, idx } = &expr.kind {
    let key = PerceusLocal::new(sym.clone(), *idx);
    if let Some(bound) = local_types.get(&key).and_then(|stack| stack.last()) {
      return merge_type_evidence(&expr.ty, bound);
    }
  }
  if !contains_incomplete_type_slot(expr.ty.as_ref()) {
    return expr.ty.clone();
  }
  let synthesized = match &expr.kind {
    PerceusExprKind::Local { sym, idx } => {
      let key = PerceusLocal::new(sym.clone(), *idx);
      local_types
        .get(&key)
        .and_then(|stack| stack.last().cloned())
        .unwrap_or_else(|| expr.ty.clone())
    }
    PerceusExprKind::Dup { body, .. } | PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } => {
      resolve_effective_expr_type(body, local_types)
    }
    PerceusExprKind::Let { binding, init, body } => {
      let init_ty = resolve_effective_expr_type(init, local_types);
      let bind_ty = merge_type_evidence(&binding.ty, &init_ty);
      let local_key = binding.local();
      local_types.entry(local_key.clone()).or_default().push(bind_ty);
      let tail_ty = body
        .last()
        .map(|tail| resolve_effective_expr_type(tail, local_types))
        .unwrap_or_else(|| expr.ty.clone());
      if let Some(stack) = local_types.get_mut(&local_key) {
        stack.pop();
      }
      tail_ty
    }
    PerceusExprKind::Do(body) => body
      .last()
      .map(|tail| resolve_effective_expr_type(tail, local_types))
      .unwrap_or_else(|| expr.ty.clone()),
    PerceusExprKind::If {
      then_branch, else_branch, ..
    } => {
      let t_ty = resolve_effective_expr_type(then_branch, local_types);
      let e_ty = resolve_effective_expr_type(else_branch, local_types);
      merge_type_evidence(&t_ty, &e_ty)
    }
    PerceusExprKind::Match { scrutinee, enum_def, arms } => {
      let scrut_ty = resolve_effective_expr_type(scrutinee, local_types);
      let mut acc = expr.ty.clone();
      for arm in arms {
        let mut bound_keys = Vec::new();
        if let PerceusMatchPattern::Variant {
          tag,
          variant_index,
          bindings,
        } = &arm.pattern
        {
          for (j, b) in bindings.iter().enumerate() {
            let b_eff = resolve_enum_variant_payload_type(enum_def.as_ref(), scrut_ty.as_ref(), tag, *variant_index, j)
              .map(|inst| merge_type_evidence(&b.ty, &inst))
              .unwrap_or_else(|| b.ty.clone());
            let key = b.local();
            local_types.entry(key.clone()).or_default().push(b_eff);
            bound_keys.push(key);
          }
        }
        let arm_ty = resolve_effective_expr_type(&arm.body, local_types);
        for key in bound_keys {
          if let Some(stack) = local_types.get_mut(&key) {
            stack.pop();
          }
        }
        acc = merge_type_evidence(&acc, &arm_ty);
      }
      acc
    }
    PerceusExprKind::ListLiteral { elem_ty, elements } => {
      let mut elem_acc = elem_ty.clone();
      for e in elements {
        let e_ty = resolve_effective_expr_type(e, local_types);
        elem_acc = merge_type_evidence(&elem_acc, &e_ty);
      }
      Arc::new(CalcitTypeAnnotation::List(elem_acc))
    }
    PerceusExprKind::SetLiteral { elem_ty, elements } => {
      let mut elem_acc = elem_ty.clone();
      for e in elements {
        let e_ty = resolve_effective_expr_type(e, local_types);
        elem_acc = merge_type_evidence(&elem_acc, &e_ty);
      }
      Arc::new(CalcitTypeAnnotation::Set(elem_acc))
    }
    PerceusExprKind::MapLiteral { key_ty, val_ty, entries } => {
      let mut k_acc = key_ty.clone();
      let mut v_acc = val_ty.clone();
      for (k, v) in entries {
        let k_eff = resolve_effective_expr_type(k, local_types);
        let v_eff = resolve_effective_expr_type(v, local_types);
        k_acc = merge_type_evidence(&k_acc, &k_eff);
        v_acc = merge_type_evidence(&v_acc, &v_eff);
      }
      Arc::new(CalcitTypeAnnotation::Map(k_acc, v_acc))
    }
    PerceusExprKind::CallDynamic { callee, args } => {
      if args.len() == 1
        && let Some(tag) = extract_literal_tag(callee)
      {
        let target_eff = resolve_effective_expr_type(&args[0], local_types);
        if let Some(ft) = resolve_struct_field_eff_type(target_eff.as_ref(), tag.ref_str(), None) {
          return ft;
        }
        if let Some((_, vt)) = extract_map_kv_types(target_eff.as_ref()) {
          return Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![vt])));
        }
      }
      resolve_effective_expr_type(callee, local_types)
        .resolve_to_fn()
        .map(|sig| sig.return_type.clone())
        .unwrap_or_else(|| expr.ty.clone())
    }
    PerceusExprKind::Lambda { captures, func } => {
      let mut inner_locals = LocalEffTypeMap::new();
      for p in &func.params {
        inner_locals.entry(p.local()).or_default().push(p.ty.clone());
      }
      for cap in captures {
        let cap_eff = local_types
          .get(&cap.local())
          .and_then(|s| s.last().cloned())
          .map(|outer| merge_type_evidence(&cap.ty, &outer))
          .unwrap_or_else(|| cap.ty.clone());
        inner_locals.entry(cap.local()).or_default().push(cap_eff);
      }
      let body_ret = func
        .body
        .last()
        .map(|tail| resolve_effective_expr_type(tail, &mut inner_locals))
        .unwrap_or_else(|| func.return_ty.clone());
      let ret_eff = merge_type_evidence(&func.return_ty, &body_ret);
      if let Some(sig) = expr.ty.resolve_to_fn() {
        let mut cloned = sig.as_ref().clone();
        cloned.return_type = merge_type_evidence(&cloned.return_type, &ret_eff);
        Arc::new(CalcitTypeAnnotation::Fn(Arc::new(cloned)))
      } else {
        expr.ty.clone()
      }
    }
    PerceusExprKind::CallMethod { receiver, method, args } => {
      let recv_eff = resolve_effective_expr_type(receiver, local_types);
      let clean = method.trim_start_matches('.').trim_start_matches(':');
      if let CalcitTypeAnnotation::DynTrait(trait_def) = recv_eff.as_ref()
        && let Some(sig) = find_trait_method_sig_raw(trait_def, clean)
      {
        sig.return_type.clone()
      } else if args.is_empty()
        && let Some(ft) = resolve_struct_field_eff_type(recv_eff.as_ref(), clean, None)
      {
        ft
      } else if args.is_empty()
        && let Some((_, vt)) = extract_map_kv_types(recv_eff.as_ref())
      {
        Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![vt])))
      } else {
        expr.ty.clone()
      }
    }
    PerceusExprKind::StructFieldGet {
      target,
      field,
      field_index,
    } => {
      let target_eff = resolve_effective_expr_type(target, local_types);
      resolve_struct_field_eff_type(target_eff.as_ref(), field.ref_str(), *field_index).unwrap_or_else(|| expr.ty.clone())
    }
    PerceusExprKind::TraitCall {
      trait_def,
      method,
      receiver,
      ..
    } => {
      let recv_eff = resolve_effective_expr_type(receiver, local_types);
      let clean = method.ref_str().trim_start_matches('.').trim_start_matches(':');
      if let Some(td) = trait_def.as_deref()
        && let Some(sig) = find_trait_method_sig_raw(td, clean)
      {
        let mut self_sub = HashMap::new();
        self_sub.insert(Arc::from("Self"), recv_eff);
        sig.return_type.substitute_type_vars(&self_sub)
      } else {
        expr.ty.clone()
      }
    }
    PerceusExprKind::ResetRef { target, value } => {
      let val_eff = resolve_effective_expr_type(value, local_types);
      if let Some(ref_inner) = extract_ref_payload_type(resolve_effective_expr_type(target, local_types).as_ref()) {
        merge_type_evidence(&ref_inner, &val_eff)
      } else {
        val_eff
      }
    }
    _ => expr.ty.clone(),
  };
  merge_type_evidence(&expr.ty, &synthesized)
}
