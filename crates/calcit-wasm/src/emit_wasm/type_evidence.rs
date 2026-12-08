use super::*;

fn evidence_is_boxable_as_boxed(actual: &WasmTypeEvidence) -> bool {
  if super::storage_already_boxed_for_boxed_slot(&actual.storage) || super::literal_fields_are_boxable(actual.literal_fields.as_ref()) {
    return true;
  }
  let ty = expand_wasm_value_type(actual.scalar_origin.as_ref().unwrap_or(&actual.annotation));
  type_is_boxable_closed_with_hint(&ty, actual.codec_hint.as_ref())
}

fn literal_container_boxable_as_boxed(
  ctx: &WasmGenCtx,
  expr: &Calcit,
  local_types: &HashMap<String, WasmTypeEvidence>,
  closures: &HashMap<String, Arc<InlineClosure>>,
  visiting: &mut HashSet<String>,
) -> Option<bool> {
  if matches!(expr, Calcit::Proc(CalcitProc::List | CalcitProc::NativeMap)) {
    return Some(true);
  }
  if let Calcit::List(items) = expr {
    if matches!(items.first(), Some(Calcit::Proc(CalcitProc::List))) {
      return Some(
        items
          .iter()
          .skip(1)
          .all(|item| expr_and_evidence_boxable_as_boxed_in_scope(ctx, item, local_types, closures, visiting)),
      );
    }
    if matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeMap))) && (items.len() - 1).is_multiple_of(2) {
      return Some(items.iter().skip(1).step_by(2).zip(items.iter().skip(2).step_by(2)).all(|(k, v)| {
        expr_and_evidence_boxable_as_boxed_in_scope(ctx, k, local_types, closures, visiting)
          && expr_and_evidence_boxable_as_boxed_in_scope(ctx, v, local_types, closures, visiting)
      }));
    }
  }
  None
}

pub(super) fn expr_and_evidence_boxable_as_boxed_in_scope(
  ctx: &WasmGenCtx,
  expr: &Calcit,
  local_types: &HashMap<String, WasmTypeEvidence>,
  closures: &HashMap<String, Arc<InlineClosure>>,
  visiting: &mut HashSet<String>,
) -> bool {
  if let Some(result) = literal_container_boxable_as_boxed(ctx, expr, local_types, closures, visiting) {
    return result;
  }
  let Some(actual) = infer_wasm_evidence_in_scope(ctx, expr, local_types, closures, visiting) else {
    return false;
  };
  evidence_is_boxable_as_boxed(&actual)
}

fn expr_with_evidence_boxable_as_boxed_in_scope(
  ctx: &WasmGenCtx,
  expr: &Calcit,
  actual: &WasmTypeEvidence,
  local_types: &HashMap<String, WasmTypeEvidence>,
  closures: &HashMap<String, Arc<InlineClosure>>,
  visiting: &mut HashSet<String>,
) -> bool {
  if let Some(result) = literal_container_boxable_as_boxed(ctx, expr, local_types, closures, visiting) {
    return result;
  }
  evidence_is_boxable_as_boxed(actual)
}

fn assert_type_boxable_in_scope(
  ctx: &WasmGenCtx,
  expr: &Calcit,
  target: &CalcitTypeAnnotation,
  actual: &WasmTypeEvidence,
  local_types: &HashMap<String, WasmTypeEvidence>,
  closures: &HashMap<String, Arc<InlineClosure>>,
  visiting: &mut HashSet<String>,
) -> Option<OpenStorage> {
  let is_boxable = matches!(target, CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Map(_, _))
    && expr_with_evidence_boxable_as_boxed_in_scope(ctx, expr, actual, local_types, closures, visiting);
  assert_type_target_open_storage_from_flags(&actual.storage, target, || is_boxable, || is_boxable)
}

fn refine_inline_closure_return_evidence(
  ctx: &WasmGenCtx,
  closure: &InlineClosure,
  tail: Option<&&Calcit>,
  body_types: &HashMap<String, WasmTypeEvidence>,
  body_closures: &HashMap<String, Arc<InlineClosure>>,
  visiting: &mut HashSet<String>,
  result: &mut Option<WasmTypeEvidence>,
) {
  let (Some(ret_ty), Some(&tail)) = (&closure.return_type, tail) else {
    return;
  };
  let mut bindings = TypeBindings::new();
  for (param, expected_ty) in closure.params.iter().zip(closure.arg_types.iter()) {
    if let Some(actual_ev) = body_types.get(param) {
      let actual_ty = actual_ev.scalar_origin.as_ref().unwrap_or(&actual_ev.annotation);
      let _ = prove_wasm_arg_bindings(actual_ty, expected_ty, &mut bindings);
    }
  }
  let inst_ret = expand_wasm_value_type(&replace_unbound_type_vars_with_never(&ret_ty.substitute_type_vars(&bindings)));
  let Some(res_ev) = result else {
    return;
  };
  if (res_ev.annotation.contains_type_var() || nil_type_evidence_is_open(&res_ev.annotation))
    && !inst_ret.contains_type_var()
    && res_ev.storage.has_boxed_slots()
    && matches!(inst_ret.as_ref(), CalcitTypeAnnotation::Map(_, _) | CalcitTypeAnnotation::List(_))
  {
    res_ev.annotation = inst_ret.clone();
  }
  if !super::storage_already_boxed_for_boxed_slot(&res_ev.storage)
    && !matches!(inst_ret.as_ref(), CalcitTypeAnnotation::Dynamic)
    && let Some(boxed_storage) = assert_type_boxable_in_scope(ctx, tail, inst_ret.as_ref(), res_ev, body_types, body_closures, visiting)
  {
    res_ev.storage = boxed_storage;
  }
}

pub(super) fn push_unique_member_type(out: &mut Vec<Arc<CalcitTypeAnnotation>>, ty: &Arc<CalcitTypeAnnotation>) {
  let exp = expand_wasm_value_type(ty);
  if !matches!(exp.as_ref(), CalcitTypeAnnotation::Never) && !out.contains(&exp) {
    out.push(exp);
  }
}

pub(super) fn join_branch_member_types(
  left: Option<Vec<Arc<CalcitTypeAnnotation>>>,
  right: Option<Vec<Arc<CalcitTypeAnnotation>>>,
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  match (left, right) {
    (Some(l), Some(r)) => {
      let mut joined = Vec::with_capacity(l.len() + r.len());
      for ty in l.iter().chain(r.iter()) {
        push_unique_member_type(&mut joined, ty);
      }
      Some(joined)
    }
    _ => None,
  }
}

/// Unresolved bare generic slots on empty collection literals act as bottom types
/// until an element or key/value pair is inserted into them.
pub(super) fn is_placeholder_collection_slot(ty: &Arc<CalcitTypeAnnotation>) -> bool {
  let exp = CalcitTypeAnnotation::expand_schema_alias(ty);
  match exp.as_ref() {
    CalcitTypeAnnotation::Never | CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::TypeSlot(_) => true,
    CalcitTypeAnnotation::TypeRef(_, args) => {
      args.is_empty() && exp.resolve_to_struct().is_none() && exp.resolve_to_enum().is_none() && exp.resolve_to_union().is_none()
    }
    _ => false,
  }
}

pub(super) fn join_collection_slot_type(
  current: &Arc<CalcitTypeAnnotation>,
  added: &Arc<CalcitTypeAnnotation>,
) -> Arc<CalcitTypeAnnotation> {
  let c = expand_wasm_value_type(current);
  let a = expand_wasm_value_type(added);
  if matches!(c.as_ref(), CalcitTypeAnnotation::Never) {
    a
  } else if matches!(a.as_ref(), CalcitTypeAnnotation::Never) || c == a {
    c
  } else if c.contains_type_var() || a.contains_type_var() {
    DYNAMIC_TYPE.clone()
  } else if a.is_proven_for(&c) {
    c
  } else if c.is_proven_for(&a) {
    a
  } else {
    DYNAMIC_TYPE.clone()
  }
}

pub(super) fn effective_collection_slot(slot: &Arc<CalcitTypeAnnotation>, is_empty: bool) -> Arc<CalcitTypeAnnotation> {
  if is_empty && is_placeholder_collection_slot(slot) {
    calcit_core::calcit::type_annotation::NEVER_TYPE.clone()
  } else {
    slot.clone()
  }
}

/// Join one `merge` operand's Map key and value types into the accumulated pair.
pub(super) fn join_merge_map_operand(
  joined_map: &mut Option<(Arc<CalcitTypeAnnotation>, Arc<CalcitTypeAnnotation>)>,
  arg_ev: &WasmTypeEvidence,
) -> bool {
  let arg_ty = expand_wasm_value_type(arg_ev.scalar_origin.as_ref().unwrap_or(&arg_ev.annotation));
  let is_empty = arg_ev.set_member_types.as_deref() == Some(&[]);
  let CalcitTypeAnnotation::Map(k, v) = arg_ty.as_ref() else {
    return false;
  };
  let eff_k = effective_collection_slot(k, is_empty);
  let eff_v = effective_collection_slot(v, is_empty);
  match joined_map {
    None => {
      *joined_map = Some((eff_k, eff_v));
    }
    Some((k_acc, v_acc)) => {
      *k_acc = join_collection_slot_type(k_acc, &eff_k);
      *v_acc = join_collection_slot_type(v_acc, &eff_v);
    }
  }
  true
}

fn nominal_enum_slot_args<'a>(ty: &'a Arc<CalcitTypeAnnotation>, expected_id: &str) -> Option<&'a [Arc<CalcitTypeAnnotation>]> {
  let def = ty.resolve_to_enum()?;
  if enum_identity_tag(&def) != expected_id {
    return None;
  }
  match ty.as_ref() {
    CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => Some(args.as_slice()),
    _ => None,
  }
}

fn nominal_struct_slot_args<'a>(
  ty: &'a Arc<CalcitTypeAnnotation>,
  expected_def: &CalcitStructDef,
) -> Option<&'a [Arc<CalcitTypeAnnotation>]> {
  let def = ty.resolve_to_struct()?;
  let same_struct = match (def.definition_ref.as_deref(), expected_def.definition_ref.as_deref()) {
    (Some(a), Some(b)) => a == b,
    _ => def.name == expected_def.name && def.fields == expected_def.fields,
  };
  if !same_struct {
    return None;
  }
  match ty.as_ref() {
    CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => Some(args.as_slice()),
    _ => None,
  }
}

fn effective_nominal_branch_slot(
  slot: &Arc<CalcitTypeAnnotation>,
  hint_slot: Option<&Arc<CalcitTypeAnnotation>>,
) -> Arc<CalcitTypeAnnotation> {
  if slot.contains_type_var() && hint_slot.is_some_and(|h| matches!(expand_wasm_value_type(h).as_ref(), CalcitTypeAnnotation::Never)) {
    calcit_core::calcit::type_annotation::NEVER_TYPE.clone()
  } else {
    slot.clone()
  }
}

pub(super) fn join_collection_branch_evidences(left: &WasmTypeEvidence, right: &WasmTypeEvidence) -> Option<WasmTypeEvidence> {
  let l_exp = CalcitTypeAnnotation::expand_schema_alias(&left.annotation);
  let r_exp = CalcitTypeAnnotation::expand_schema_alias(&right.annotation);
  let l_empty = left.set_member_types.as_deref() == Some(&[]);
  let r_empty = right.set_member_types.as_deref() == Some(&[]);
  if let (Some(l_def), Some(r_def)) = (l_exp.resolve_to_enum(), r_exp.resolve_to_enum()) {
    let expected_id = enum_identity_tag(&l_def);
    if enum_identity_tag(&r_def) == expected_id
      && let (Some(l_args), Some(r_args)) = (
        nominal_enum_slot_args(&l_exp, &expected_id),
        nominal_enum_slot_args(&r_exp, &expected_id),
      )
      && l_args.len() == r_args.len()
      && !l_args.is_empty()
    {
      let l_hint = left.codec_hint.as_ref().map(expand_wasm_value_type).and_then(|h| match h.as_ref() {
        CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args)
          if h.resolve_to_enum().is_some_and(|d| enum_identity_tag(&d) == expected_id) =>
        {
          Some(args.clone())
        }
        _ => None,
      });
      let r_hint = right
        .codec_hint
        .as_ref()
        .map(expand_wasm_value_type)
        .and_then(|h| match h.as_ref() {
          CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args)
            if h.resolve_to_enum().is_some_and(|d| enum_identity_tag(&d) == expected_id) =>
          {
            Some(args.clone())
          }
          _ => None,
        });
      let joined_args = l_args
        .iter()
        .zip(r_args.iter())
        .enumerate()
        .map(|(idx, (la, ra))| {
          join_collection_slot_type(
            &effective_nominal_branch_slot(la, l_hint.as_deref().and_then(|args| args.get(idx))),
            &effective_nominal_branch_slot(ra, r_hint.as_deref().and_then(|args| args.get(idx))),
          )
        })
        .collect();
      return Some(WasmTypeEvidence {
        annotation: Arc::new(CalcitTypeAnnotation::Enum(Arc::new(l_def), Arc::new(joined_args))),
        exact_impls: left.exact_impls && right.exact_impls,
        ..WasmTypeEvidence::contract(DYNAMIC_TYPE.clone())
      });
    }
  }
  if let (Some(l_def), Some(r_def)) = (l_exp.resolve_to_struct(), r_exp.resolve_to_struct())
    && let (Some(l_args), Some(r_args)) = (nominal_struct_slot_args(&l_exp, &l_def), nominal_struct_slot_args(&r_exp, &l_def))
    && nominal_struct_slot_args(&r_exp, &r_def).is_some()
    && l_args.len() == r_args.len()
    && !l_args.is_empty()
  {
    let joined_args = l_args
      .iter()
      .zip(r_args.iter())
      .map(|(la, ra)| join_collection_slot_type(la, ra))
      .collect();
    return Some(WasmTypeEvidence {
      annotation: Arc::new(CalcitTypeAnnotation::Struct(Arc::new(l_def), Arc::new(joined_args))),
      exact_impls: left.exact_impls && right.exact_impls,
      ..WasmTypeEvidence::contract(DYNAMIC_TYPE.clone())
    });
  }
  let annotation = match (l_exp.as_ref(), r_exp.as_ref()) {
    (CalcitTypeAnnotation::Map(lk, lv), CalcitTypeAnnotation::Map(rk, rv)) => Arc::new(CalcitTypeAnnotation::Map(
      join_collection_slot_type(&effective_collection_slot(lk, l_empty), &effective_collection_slot(rk, r_empty)),
      join_collection_slot_type(&effective_collection_slot(lv, l_empty), &effective_collection_slot(rv, r_empty)),
    )),
    (CalcitTypeAnnotation::Set(le), CalcitTypeAnnotation::Set(re)) => Arc::new(CalcitTypeAnnotation::Set(join_collection_slot_type(
      &effective_collection_slot(le, l_empty),
      &effective_collection_slot(re, r_empty),
    ))),
    _ => return None,
  };
  Some(WasmTypeEvidence {
    annotation,
    set_member_types: join_branch_member_types(left.set_member_types.clone(), right.set_member_types.clone()),
    ..WasmTypeEvidence::contract(DYNAMIC_TYPE.clone())
  })
}

/// Infer list evidence for `&list:concat` / `concat`, preserving closed heterogeneous
/// element types across lists and tuples without unwrapping explicit `assert-type` widening.
pub(super) fn infer_list_concat_evidence(
  ctx: &WasmGenCtx,
  args: &[Calcit],
  local_types: &HashMap<String, WasmTypeEvidence>,
  closures: &HashMap<String, Arc<InlineClosure>>,
  visiting: &mut HashSet<String>,
) -> Option<WasmTypeEvidence> {
  let never = calcit_core::calcit::type_annotation::NEVER_TYPE.clone();
  let mut elem_types = Vec::new();
  let mut constructors = Some(ListConstructors::Empty);
  let mut any_boxed = false;
  let mut all_promote_to_boxed = true;
  let mut single_storage = OpenStorage::Unspecified;
  for arg in args {
    let arg_ev = infer_wasm_evidence_in_scope(ctx, arg, local_types, closures, visiting)?;
    if args.len() == 1 {
      single_storage = arg_ev.storage.clone();
    }
    let arg_boxed = arg_ev.storage == OpenStorage::Boxed
      || matches!(&arg_ev.storage, OpenStorage::ListOf(inner) if matches!(inner.as_ref(), OpenStorage::Boxed));
    any_boxed |= arg_boxed;
    let arg_ty = expand_wasm_value_type(&arg_ev.annotation);
    let homogeneous_closed = |elems: &[Arc<CalcitTypeAnnotation>]| {
      let refs: Vec<_> = elems.iter().collect();
      elems.is_empty()
        || (!elems
          .iter()
          .any(|t| nil_type_evidence_is_open(&expand_wasm_value_type(t)) || t.contains_type_var())
          && !equality::slot_types_mixed_or_open(&refs))
    };
    let arg_homogeneous_or_empty = if let Some(elems) = &arg_ev.list_element_types {
      homogeneous_closed(elems)
    } else {
      match arg_ty.as_ref() {
        CalcitTypeAnnotation::List(inner) => {
          let inner_ty = expand_wasm_value_type(inner);
          !nil_type_evidence_is_open(&inner_ty)
            && !inner_ty.contains_type_var()
            && !concrete_types_have_scalar_collision(&inner_ty, &inner_ty, 0)
        }
        CalcitTypeAnnotation::Tuple(slots) => homogeneous_closed(slots),
        _ => false,
      }
    };
    all_promote_to_boxed &= arg_boxed || arg_homogeneous_or_empty;
    // Only facts about every element survive concatenation; positions move.
    let uniform = arg_ev
      .element_constructor
      .as_ref()
      .filter(|c| matches!(c, ListConstructors::Empty | ListConstructors::EnumElements(_)));
    constructors = ListConstructors::join(constructors.as_ref(), uniform);
    if let Some(elems) = &arg_ev.list_element_types {
      for ty in elems {
        push_unique_member_type(&mut elem_types, ty);
      }
      continue;
    }
    match arg_ty.as_ref() {
      CalcitTypeAnnotation::List(inner) => push_unique_member_type(&mut elem_types, inner),
      CalcitTypeAnnotation::Tuple(slots) => {
        for slot in slots.iter() {
          push_unique_member_type(&mut elem_types, slot);
        }
      }
      _ => return None,
    }
  }
  let joined = elem_types.iter().fold(never, |acc, ty| join_collection_slot_type(&acc, ty));
  let closed = |ty: &Arc<CalcitTypeAnnotation>| !nil_type_evidence_is_open(&expand_wasm_value_type(ty)) && !ty.contains_type_var();
  let (inner, members, elem_scalar_collision) = if let [only] = elem_types.as_slice() {
    (only.clone(), None, false)
  } else if elem_types.is_empty() || closed(&joined) {
    (joined, None, false)
  } else {
    let has_scalar_collision = elem_types.iter().any(|a| {
      elem_types
        .iter()
        .any(|b| equality::list_element_types_have_scalar_collision(a, b, 0))
    });
    (
      DYNAMIC_TYPE.clone(),
      elem_types.iter().all(closed).then_some(elem_types),
      has_scalar_collision,
    )
  };
  let strict_boxed = any_boxed || (all_promote_to_boxed && members.is_some() && elem_scalar_collision);
  let storage = if args.len() == 1 && !matches!(single_storage, OpenStorage::Unspecified) {
    single_storage
  } else if strict_boxed {
    OpenStorage::Boxed
  } else {
    OpenStorage::Unspecified
  };
  Some(WasmTypeEvidence {
    storage,
    element_constructor: constructors,
    list_element_types: members,
    ..WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::List(inner)))
  })
}

pub(super) fn infer_wasm_static_type(ctx: &WasmGenCtx, expr: &Calcit) -> Option<Arc<CalcitTypeAnnotation>> {
  infer_wasm_value_evidence(ctx, expr).map(|evidence| evidence.annotation)
}

pub(super) fn infer_wasm_codec_hint(ctx: &WasmGenCtx, expr: &Calcit) -> Option<Arc<CalcitTypeAnnotation>> {
  infer_wasm_value_evidence(ctx, expr).map(|evidence| {
    let ty = evidence.codec_hint.unwrap_or(evidence.annotation);
    expand_wasm_value_type(&ty)
  })
}

pub(super) fn infer_wasm_value_evidence(ctx: &WasmGenCtx, expr: &Calcit) -> Option<WasmTypeEvidence> {
  infer_wasm_evidence_in_scope(ctx, expr, &ctx.local_types, &ctx.lambda_locals, &mut HashSet::new())
}

pub(super) fn infer_wasm_evidence(ctx: &WasmGenCtx, expr: &Calcit) -> WasmTypeEvidence {
  infer_wasm_value_evidence(ctx, expr).unwrap_or_else(|| WasmTypeEvidence::contract(DYNAMIC_TYPE.clone()))
}

pub(super) fn is_option_none_expr(expr: &Calcit) -> bool {
  match expr {
    Calcit::Import(CalcitImport { ns, def, .. }) => ns.as_ref() == "calcit.core" && def.as_ref() == "None",
    Calcit::List(xs) if matches!(xs.first(), Some(Calcit::Proc(CalcitProc::NativeNamedEnumNew))) => {
      matches!(xs.get(2), Some(Calcit::Tag(tag)) if tag.ref_str() == "none")
    }
    _ => false,
  }
}

pub(super) fn option_some_payload_expr(expr: &Calcit) -> Option<&Calcit> {
  match expr {
    Calcit::List(xs) if matches!(xs.first(), Some(Calcit::Proc(CalcitProc::NativeNamedEnumNew))) => {
      if matches!(xs.get(2), Some(Calcit::Tag(tag)) if tag.ref_str() == "some") {
        xs.get(3)
      } else {
        None
      }
    }
    Calcit::List(xs) => match xs.first() {
      Some(Calcit::Import(CalcitImport { ns, def, .. })) if ns.as_ref() == "calcit.core" && def.as_ref() == "Some" => xs.get(1),
      Some(Calcit::Symbol { sym, info, .. }) if info.at_ns.as_ref() == "calcit.core" && sym.as_ref() == "Some" => xs.get(1),
      _ => None,
    },
    _ => None,
  }
}

fn map_value_evidence(
  ctx: &WasmGenCtx,
  pairs: &[(Calcit, Calcit)],
  local_types: &HashMap<String, WasmTypeEvidence>,
  closures: &HashMap<String, Arc<InlineClosure>>,
  visiting: &mut HashSet<String>,
) -> Vec<WasmTypeEvidence> {
  pairs
    .iter()
    .map(|(_, value)| {
      infer_wasm_evidence_in_scope(ctx, value, local_types, closures, visiting)
        .unwrap_or_else(|| WasmTypeEvidence::contract(DYNAMIC_TYPE.clone()))
    })
    .collect()
}

// Only immutable Tag-keyed maps whose values are known heap objects supply
// field evidence. A codec hint describes serialization, not the stored type.
fn literal_fields(pairs: &[(Calcit, Calcit)], values: &[WasmTypeEvidence]) -> Option<Arc<BTreeMap<String, LiteralField>>> {
  if pairs.len() > MAX_IMPL_ALTERNATIVES {
    return None;
  }
  pairs
    .iter()
    .zip(values)
    .map(|((key, _), value)| {
      let Calcit::Tag(tag) = key else {
        return None;
      };
      let ty = expand_wasm_value_type(&value.annotation);
      (ContainerSlotKind::from_type_annotation(&ty) == ContainerSlotKind::ExactHeapPtr).then(|| {
        (
          tag.ref_str().to_owned(),
          LiteralField {
            ty,
            fields: value.literal_fields.clone(),
            boxed_storage: super::storage_already_boxed_for_boxed_slot(&value.storage),
          },
        )
      })
    })
    .collect::<Option<BTreeMap<_, _>>>()
    .map(Arc::new)
}

fn literal_tag_map_codec_hint(
  pairs: &[(Calcit, Calcit)],
  values: &[WasmTypeEvidence],
  annotation: &Arc<CalcitTypeAnnotation>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if pairs.is_empty() || !pairs.iter().all(|(k, _)| matches!(k, Calcit::Tag(_))) {
    return None;
  }
  let mut fields: Vec<cirru_edn::EdnTag> = Vec::new();
  let mut field_types: Vec<Arc<CalcitTypeAnnotation>> = Vec::new();
  let mut any_val_hint = false;
  for ((k_expr, _), value) in pairs.iter().zip(values) {
    let Calcit::Tag(tag) = k_expr else { continue };
    any_val_hint |= value.codec_hint.is_some();
    let val_ty = expand_wasm_value_type(value.codec_hint.as_ref().unwrap_or(&value.annotation));
    if let Some(pos) = fields.iter().position(|f| f == tag) {
      field_types[pos] = val_ty;
    } else {
      fields.push(tag.clone());
      field_types.push(val_ty);
    }
  }
  let is_dynamic_val = matches!(
    expand_wasm_value_type(annotation).as_ref(),
    CalcitTypeAnnotation::Map(_, v) if matches!(v.as_ref(), CalcitTypeAnnotation::Dynamic)
  );
  let heterogeneous = field_types.first().is_some_and(|first| field_types.iter().any(|t| t != first));
  if !(any_val_hint || is_dynamic_val || heterogeneous) {
    return None;
  }
  let synth = Arc::new(CalcitStructDef {
    definition_ref: None,
    name: cirru_edn::EdnTag::from("__wasm_literal_map__"),
    fields: Arc::new(fields),
    declaration_fields: None,
    field_types: Arc::new(field_types),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    field_defaults: Arc::new(vec![]),
    impls: vec![],
  });
  Some(Arc::new(CalcitTypeAnnotation::Map(
    Arc::new(CalcitTypeAnnotation::StructValue(synth.clone())),
    Arc::new(CalcitTypeAnnotation::Struct(synth, Arc::new(vec![]))),
  )))
}

pub(super) fn prove_wasm_arg_bindings(
  actual: &Arc<CalcitTypeAnnotation>,
  expected: &CalcitTypeAnnotation,
  bindings: &mut TypeBindings,
) -> bool {
  let mut trial = bindings.clone();
  if !actual.prove_available_bindings(expected, &mut trial).is_mismatch() {
    *bindings = trial;
    return true;
  }
  if matches!(actual.as_ref(), CalcitTypeAnnotation::Tuple(_)) {
    let mut list_trial = bindings.clone();
    let open_list = Arc::new(CalcitTypeAnnotation::List(DYNAMIC_TYPE.clone()));
    if !open_list.prove_available_bindings(expected, &mut list_trial).is_mismatch() {
      *bindings = list_trial;
      return true;
    }
  }
  false
}

pub(super) fn data_shape_node_to_annotation(graph: &DataShapeGraph, node_id: usize, depth: usize) -> Arc<CalcitTypeAnnotation> {
  if depth >= 32 {
    return DYNAMIC_TYPE.clone();
  }
  let Some(node) = graph.nodes.get(node_id) else {
    return DYNAMIC_TYPE.clone();
  };
  match node {
    DataShapeNode::Dynamic => DYNAMIC_TYPE.clone(),
    DataShapeNode::Nil => Arc::new(CalcitTypeAnnotation::Nil),
    DataShapeNode::Unit => Arc::new(CalcitTypeAnnotation::Unit),
    DataShapeNode::Bool => Arc::new(CalcitTypeAnnotation::Bool),
    DataShapeNode::Number => Arc::new(CalcitTypeAnnotation::Number),
    DataShapeNode::Numeric(kind) => Arc::new(CalcitTypeAnnotation::Numeric(*kind)),
    DataShapeNode::String => Arc::new(CalcitTypeAnnotation::String),
    DataShapeNode::Symbol => Arc::new(CalcitTypeAnnotation::Symbol),
    DataShapeNode::Tag => Arc::new(CalcitTypeAnnotation::Tag),
    DataShapeNode::Buffer => Arc::new(CalcitTypeAnnotation::Buffer),
    DataShapeNode::CirruQuote => Arc::new(CalcitTypeAnnotation::CirruQuote),
    DataShapeNode::FfiResource => Arc::new(CalcitTypeAnnotation::FfiResource),
    DataShapeNode::List(inner) => Arc::new(CalcitTypeAnnotation::List(data_shape_node_to_annotation(graph, *inner, depth + 1))),
    DataShapeNode::Tuple(items) => Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(
      items
        .iter()
        .map(|item| data_shape_node_to_annotation(graph, *item, depth + 1))
        .collect(),
    ))),
    DataShapeNode::Set(inner) => Arc::new(CalcitTypeAnnotation::Set(data_shape_node_to_annotation(graph, *inner, depth + 1))),
    DataShapeNode::Map { key, value } => Arc::new(CalcitTypeAnnotation::Map(
      data_shape_node_to_annotation(graph, *key, depth + 1),
      data_shape_node_to_annotation(graph, *value, depth + 1),
    )),
    DataShapeNode::Ref(inner) => Arc::new(CalcitTypeAnnotation::Ref(
      data_shape_node_to_annotation(graph, *inner, depth + 1),
      Default::default(),
    )),
    DataShapeNode::MapOption { nominal, inner, .. } => Arc::new(CalcitTypeAnnotation::Enum(
      nominal.clone(),
      Arc::new(vec![data_shape_node_to_annotation(graph, *inner, depth + 1)]),
    )),
    DataShapeNode::Struct { nominal, type_args, .. } => {
      if type_args.is_empty() {
        Arc::new(CalcitTypeAnnotation::StructValue(nominal.clone()))
      } else {
        Arc::new(CalcitTypeAnnotation::Struct(nominal.clone(), Arc::new(type_args.to_vec())))
      }
    }
    DataShapeNode::Enum { nominal, type_args, .. } => {
      Arc::new(CalcitTypeAnnotation::Enum(nominal.clone(), Arc::new(type_args.to_vec())))
    }
    DataShapeNode::Union { name, nominal_path, .. } => {
      if let Some((ns, def)) = nominal_path {
        Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{def}")), Arc::new(vec![])))
      } else {
        Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), Arc::new(vec![])))
      }
    }
  }
}

pub(super) fn resolve_codec_target_annotation(items: &calcit_core::calcit::CalcitList) -> Option<Arc<CalcitTypeAnnotation>> {
  items
    .get(3)
    .and_then(DataShapeGraph::from_calcit_handle)
    .map(|graph| data_shape_node_to_annotation(&graph, graph.root, 0))
    .or_else(|| {
      items
        .get(2)
        .map(|form| CalcitTypeAnnotation::parse_type_annotation_form_with_generics(form, &[]))
    })
}

pub(super) fn resolved_struct_fields_for_annotation(
  annotation: &Arc<CalcitTypeAnnotation>,
) -> Option<Vec<(cirru_edn::EdnTag, Arc<CalcitTypeAnnotation>)>> {
  let expanded = expand_wasm_value_type(annotation);
  match expanded.as_ref() {
    CalcitTypeAnnotation::Struct(nominal, args) => edn::resolved_struct_fields(nominal, args).ok(),
    CalcitTypeAnnotation::StructValue(nominal) => edn::resolved_struct_fields(nominal, &[]).ok(),
    CalcitTypeAnnotation::TypeRef(_, args) => expanded
      .resolve_to_struct()
      .and_then(|nominal| edn::resolved_struct_fields(&nominal, args).ok()),
    _ => None,
  }
}

/// A closed heterogeneous record can preserve every scalar kind when exposing
/// its fields through a single open Map value slot.
pub(super) fn needs_boxed_struct_map(fields: &[(cirru_edn::EdnTag, Arc<CalcitTypeAnnotation>)]) -> bool {
  fields.first().is_some_and(|(_, first)| fields.iter().any(|(_, ty)| ty != first))
    && fields.iter().all(|(_, ty)| {
      let ty = expand_wasm_value_type(ty);
      proven_scalar_kind(&ty).is_some() || ContainerSlotKind::from_type_annotation(&ty) == ContainerSlotKind::ExactHeapPtr
    })
}

/// Infer the static call result when a local variable refers to an inline closure,
/// a known non-inline callable target, or a typed function value.
pub(super) fn infer_local_call_result(
  ctx: &WasmGenCtx,
  name: &str,
  items: &calcit_core::calcit::CalcitList,
  local_types: &HashMap<String, WasmTypeEvidence>,
  closures: &HashMap<String, Arc<InlineClosure>>,
  visiting: &mut HashSet<String>,
) -> Option<WasmTypeEvidence> {
  if let Some(closure) = closures.get(name) {
    return infer_inline_closure_result(ctx, closure, &items.drop_left().to_vec(), local_types, closures, visiting);
  }
  let bound = local_types.get(name)?;
  if let Some(known_fn) = &bound.known_function {
    let mut direct = vec![Calcit::Import(known_fn.clone())];
    direct.extend(items.iter().skip(1).cloned());
    return infer_wasm_evidence_in_scope(ctx, &Calcit::from(direct), local_types, closures, visiting);
  }
  let fn_sig = bound.annotation.resolve_to_fn()?;
  (!fn_sig.return_type.contains_type_var()).then(|| WasmTypeEvidence::contract(fn_sig.return_type.clone()))
}

pub(super) fn local_narrows_open_bound(bound: &WasmTypeEvidence, local: &CalcitLocal) -> bool {
  let bound_ty = expand_wasm_value_type(&bound.annotation);
  let local_ty = expand_wasm_value_type(&local.type_info);
  (nil_type_evidence_is_open(&bound_ty)
    || matches!(
      bound_ty.as_ref(),
      CalcitTypeAnnotation::Nullable(_, _) | CalcitTypeAnnotation::Custom(_)
    ))
    && !nil_type_evidence_is_open(&local_ty)
    && !matches!(
      local_ty.as_ref(),
      CalcitTypeAnnotation::Nullable(_, _) | CalcitTypeAnnotation::Custom(_)
    )
}

pub(super) fn infer_wasm_evidence_in_scope(
  ctx: &WasmGenCtx,
  expr: &Calcit,
  local_types: &HashMap<String, WasmTypeEvidence>,
  closures: &HashMap<String, Arc<InlineClosure>>,
  visiting: &mut HashSet<String>,
) -> Option<WasmTypeEvidence> {
  if expression_definitely_diverges(expr)
    || matches!(expr, Calcit::List(items) if matches!(items.first(), Some(Calcit::Proc(CalcitProc::Recur))))
  {
    return Some(WasmTypeEvidence::contract(calcit_core::calcit::type_annotation::NEVER_TYPE.clone()));
  }
  let mut result = match expr {
    Calcit::Local(local) => {
      if let Some(bound) = local_types.get(local.sym.as_ref()) {
        if local_narrows_open_bound(bound, local) {
          let local_ty = expand_wasm_value_type(&local.type_info);
          Some(WasmTypeEvidence {
            annotation: local.type_info.clone(),
            storage: if ContainerSlotKind::from_type_annotation(&local_ty) == ContainerSlotKind::ExactHeapPtr {
              bound.storage.clone()
            } else {
              OpenStorage::Unspecified
            },
            ..bound.clone()
          })
        } else {
          Some(bound.clone())
        }
      } else {
        Some(WasmTypeEvidence {
          known_function: resolve_known_function_value(ctx, expr),
          ..WasmTypeEvidence::contract(local.type_info.clone())
        })
      }
    }
    Calcit::Symbol { sym, .. } if local_types.contains_key(sym.as_ref()) => local_types.get(sym.as_ref()).cloned(),
    Calcit::List(items) if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::If, _))) => {
      if let Some(taken) = static_predicate_condition_outcome_in_scope(
        ctx,
        items.get(1)?,
        false,
        local_types,
        closures,
        &control_flow::PredicateScope::default(),
        visiting,
      ) {
        return if taken {
          infer_wasm_evidence_in_scope(ctx, items.get(2)?, local_types, closures, visiting)
        } else {
          infer_wasm_evidence_in_scope(ctx, items.get(3).unwrap_or(&Calcit::Unit), local_types, closures, visiting)
        };
      }
      // The lowered list first constructs None or Some(item). Only the live
      // payload contributes T; use its specialized scope rather than the generic AST.
      let then_expr = items.get(2)?;
      let else_expr = items.get(3).unwrap_or(&Calcit::Unit);
      for (empty, present) in [(then_expr, else_expr), (else_expr, then_expr)] {
        if let (Calcit::List(none), Calcit::List(some)) = (empty, present)
          && none.len() == 3
          && some.len() == 4
          && is_option_none_expr(empty)
          && let Some(payload) = option_some_payload_expr(present)
          && let (Ok(left), Ok(right)) = (resolve_enum_ref(&none[1]), resolve_enum_ref(&some[1]))
          && left.definition_ref().is_some_and(|name| name.as_ref() == "calcit.core/Option")
          && right.definition_ref() == left.definition_ref()
          && let Some(value) = infer_wasm_evidence_in_scope(ctx, payload, local_types, closures, visiting)
        {
          return Some(WasmTypeEvidence {
            storage: OpenStorage::variant("some", vec![value.storage]),
            ..WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Enum(
              Arc::new(left),
              Arc::new(vec![value.annotation]),
            )))
          });
        }
      }
      let consequent = infer_wasm_evidence_in_scope(ctx, then_expr, local_types, closures, visiting)?;
      let alternative = infer_wasm_evidence_in_scope(ctx, else_expr, local_types, closures, visiting)?;
      let element_constructor =
        ListConstructors::join(consequent.element_constructor.as_ref(), alternative.element_constructor.as_ref());
      // A data-shape join may discard attached implementations. Preserve a
      // call-site identity only when both live branches carry identical evidence.
      if matches!(alternative.annotation.as_ref(), CalcitTypeAnnotation::Never) {
        return Some(consequent);
      } else if matches!(consequent.annotation.as_ref(), CalcitTypeAnnotation::Never) {
        return Some(alternative);
      }
      let enum_slots = consequent.joined_enum_slots(&alternative);
      let joined_storage = consequent
        .storage
        .join(&alternative.storage)
        .filter(|storage| *storage != OpenStorage::Unspecified);
      let joined = if consequent == alternative {
        let codec_hint = if consequent.codec_hint == alternative.codec_hint {
          consequent.codec_hint.clone()
        } else {
          None
        };
        let scalar_origin = if consequent.scalar_origin == alternative.scalar_origin {
          consequent.scalar_origin.clone()
        } else {
          None
        };
        let known_function = if consequent.known_function == alternative.known_function {
          consequent.known_function.clone()
        } else {
          None
        };
        let set_member_types = join_branch_member_types(consequent.set_member_types.clone(), alternative.set_member_types);
        let list_element_types = join_branch_member_types(consequent.list_element_types.clone(), alternative.list_element_types);
        Some(WasmTypeEvidence {
          codec_hint,
          scalar_origin,
          known_function,
          set_member_types,
          list_element_types,
          literal_fields: consequent.literal_fields.filter(|f| Some(f) == alternative.literal_fields.as_ref()),
          ..consequent
        })
      } else if let Some(merged) = join_collection_branch_evidences(&consequent, &alternative) {
        Some(merged)
      } else {
        infer_static_type_from_expr(expr)
          .or_else(|| joined_storage.as_ref().map(|_| DYNAMIC_TYPE.clone()))
          .map(WasmTypeEvidence::contract)
      };
      joined.map(|joined| WasmTypeEvidence {
        enum_slots,
        element_constructor,
        storage: joined_storage.unwrap_or(joined.storage),
        ..joined
      })
    }
    Calcit::List(items) if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::CoreLet, _))) => {
      let Calcit::List(pair) = items.get(1)? else { return None };
      let tail = items.iter().skip(2).last()?;
      if pair.is_empty() {
        return infer_wasm_evidence_in_scope(ctx, tail, local_types, closures, visiting);
      }
      let name = match pair.first()? {
        Calcit::Local(local) => local.sym.as_ref(),
        Calcit::Symbol { sym, .. } => sym.as_ref(),
        _ => return None,
      };
      let annotation = infer_wasm_evidence_in_scope(ctx, pair.get(1)?, local_types, closures, visiting)
        .unwrap_or_else(|| WasmTypeEvidence::contract(DYNAMIC_TYPE.clone()));
      let mut body_types = local_types.clone();
      body_types.insert(name.to_owned(), annotation);
      let mut body_closures = closures.clone();
      if let Some(closure) = resolve_inline_closure_in_scope(ctx, pair.get(1)?, local_types, closures) {
        body_closures.insert(name.to_owned(), closure);
      } else {
        body_closures.remove(name);
      }
      infer_wasm_evidence_in_scope(ctx, tail, &body_types, &body_closures, visiting)
    }
    Calcit::List(items) if matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeStruct))) => items
      .get(1)
      .and_then(|definition| resolve_struct_ref(definition).ok())
      .map(|definition| {
        let mut codec_hint = (!definition.generics.is_empty())
          .then(|| infer_static_type_from_expr(expr))
          .flatten();
        if definition.generics.is_empty()
          && items.len() == 2 + definition.fields.len() * 2
          && definition
            .field_types
            .iter()
            .any(|ty| nil_type_evidence_is_open(&expand_wasm_value_type(ty)))
        {
          let mut refined_field_types = (*definition.field_types).clone();
          let mut refined = false;
          let pair_items: Vec<&Calcit> = items.iter().skip(2).collect();
          for pair in pair_items.as_chunks::<2>().0 {
            if let [Calcit::Tag(tag), val_expr] = *pair
              && let Some(idx) = definition.fields.iter().position(|f| f == tag)
              && nil_type_evidence_is_open(&expand_wasm_value_type(&refined_field_types[idx]))
              && let Some(val_ev) = infer_wasm_evidence_in_scope(ctx, val_expr, local_types, closures, visiting)
            {
              let expanded = expand_wasm_value_type(val_ev.codec_hint.as_ref().unwrap_or(&val_ev.annotation));
              if !nil_type_evidence_is_open(&expanded) {
                refined_field_types[idx] = expanded;
                refined = true;
              }
            }
          }
          if refined {
            let mut refined_def = definition.clone();
            refined_def.field_types = Arc::new(refined_field_types);
            codec_hint = Some(Arc::new(CalcitTypeAnnotation::StructValue(Arc::new(refined_def))));
          }
        }
        WasmTypeEvidence {
          annotation: Arc::new(CalcitTypeAnnotation::StructValue(Arc::new(definition))),
          codec_hint,
          exact_impls: true,
          ..WasmTypeEvidence::contract(DYNAMIC_TYPE.clone())
        }
      }),
    Calcit::List(items) => items
      .first()
      .and_then(|head| match head {
        Calcit::Syntax(CalcitSyntax::AnyBox, _) => Some(WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Any))),
        Calcit::Syntax(CalcitSyntax::AnyDowncast, _) if items.len() >= 3 => {
          let lowered = items
            .get(3)
            .and_then(calcit_core::calcit::CompiledAnyTypeId::from_calcit_handle)
            .is_some();
          let target = if lowered {
            CalcitTypeAnnotation::parse_type_annotation_form_with_generics(&items[2], &[])
          } else {
            let desugared = calcit_core::calcit::type_expr::desugar_quoted_form(&items[2])
              .or_else(|| calcit_core::calcit::type_expr::desugar_bare_form(&items[2]))
              .and_then(Result::ok);
            CalcitTypeAnnotation::parse_type_annotation_form_with_generics(desugared.as_ref().unwrap_or(&items[2]), &[])
          };
          let normalized = CalcitTypeAnnotation::normalize_any_downcast_target(&target);
          Some(WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::TypeRef(
            Arc::from("calcit.core/Option"),
            Arc::new(vec![normalized]),
          ))))
        }
        Calcit::Syntax(CalcitSyntax::Match, _) if items.len() >= 3 => {
          let args = items.drop_left().to_vec();
          if let Some(shape) = calcit_core::codegen::destruct_list_match_shape(&args)
            && super::type_evidence::destruct_list_subject_is_known_empty(&shape, local_types)
          {
            return infer_wasm_evidence_in_scope(ctx, shape.none_body, local_types, closures, visiting);
          }
          let subject_ev = infer_wasm_evidence_in_scope(ctx, &items[1], local_types, closures, visiting);
          let subject_ty = subject_ev
            .as_ref()
            .map(|ev| CalcitTypeAnnotation::expand_schema_alias(ev.scalar_origin.as_ref().unwrap_or(&ev.annotation)));
          let anon_enum = match &items[1] {
            Calcit::List(xs)
              if xs.len() >= 2 && matches!(xs.first(), Some(Calcit::Proc(CalcitProc::NativeEnum | CalcitProc::NativeEnumNew))) =>
            {
              if let Some(Calcit::Tag(t)) = xs.get(1) {
                let payloads = xs
                  .iter()
                  .skip(2)
                  .map(|p| {
                    infer_wasm_evidence_in_scope(ctx, p, local_types, closures, visiting)
                      .unwrap_or_else(|| WasmTypeEvidence::contract(DYNAMIC_TYPE.clone()))
                  })
                  .collect::<Vec<_>>();
                Some((t.ref_str().to_owned(), payloads))
              } else {
                None
              }
            }
            _ => None,
          };
          let mut branches = control_flow::match_branches(items.iter().skip(2));
          if let Some(shape) = subject_ev.as_ref().and_then(|ev| ev.enum_slots.as_ref()) {
            shape.retain_branches(&mut branches);
          }
          let mut joined: Option<WasmTypeEvidence> = None;
          let mut storage: Option<OpenStorage> = None;
          for branch in branches {
            let Calcit::List(pair) = branch else { continue };
            if pair.len() != 2 {
              continue;
            }
            let pattern = &pair[0];
            let body = &pair[1];
            let mut branch_types = local_types.clone();
            if let Calcit::List(pat_xs) = pattern
              && let Some(Calcit::Tag(pat_tag)) = pat_xs.first()
            {
              let tag_name = pat_tag.ref_str();
              if let Some((anon_tag, anon_payloads)) = &anon_enum
                && anon_tag == tag_name
              {
                for (bind_idx, binding) in pat_xs.iter().skip(1).enumerate() {
                  let bind_name = match binding {
                    Calcit::Local(CalcitLocal { sym, .. }) | Calcit::Symbol { sym, .. } => sym.as_ref(),
                    _ => continue,
                  };
                  if let Some(ev) = anon_payloads.get(bind_idx) {
                    branch_types.insert(bind_name.to_owned(), ev.clone());
                  }
                }
              } else if let Some(ty) = &subject_ty
                && let Some(enum_def) = ty.resolve_to_enum()
                && let Some(variant) = enum_def.find_variant_by_name(tag_name)
              {
                let type_args = match ty.as_ref() {
                  CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => args.as_slice(),
                  _ => &[],
                };
                let bindings: TypeBindings = enum_def.generics().iter().cloned().zip(type_args.iter().cloned()).collect();
                for (bind_idx, binding) in pat_xs.iter().skip(1).enumerate() {
                  let bind_name = match binding {
                    Calcit::Local(CalcitLocal { sym, .. }) | Calcit::Symbol { sym, .. } => sym.as_ref(),
                    _ => continue,
                  };
                  if tag_name == "some"
                    && bind_idx == 0
                    && enum_def
                      .definition_ref()
                      .is_some_and(|name| name.as_ref() == "calcit.core/ListDestruct")
                    && let Some(subject) = calcit_core::codegen::destruct_list_subject(&items[1])
                    && let Some(list) = infer_wasm_evidence_in_scope(ctx, subject, local_types, closures, visiting)
                    && let Some(element) = list.known_list_element()
                  {
                    branch_types.insert(bind_name.to_owned(), element);
                    continue;
                  }
                  if let Some(slot) = subject_ev
                    .as_ref()
                    .and_then(|ev| ev.enum_slots.as_ref())
                    .and_then(|shape| shape.known_payload(tag_name, bind_idx))
                  {
                    branch_types.insert(
                      bind_name.to_owned(),
                      WasmTypeEvidence {
                        storage: slot.aggregate_storage.clone(),
                        ..WasmTypeEvidence::contract(slot.ty.clone())
                      },
                    );
                    continue;
                  }
                  if let Some(pt) = variant.payload_types().get(bind_idx) {
                    let sub_pt = replace_unbound_type_vars_with_never(&pt.substitute_type_vars(&bindings));
                    let open_dynamic_slot = contains_open_dynamic(pt) || contains_open_dynamic(&sub_pt);
                    let chosen = resolve_match_payload_type(binding, sub_pt);
                    branch_types.insert(
                      bind_name.to_owned(),
                      WasmTypeEvidence {
                        storage: if open_dynamic_slot || subject_ev.as_ref().is_some_and(|ev| ev.storage == OpenStorage::Boxed) {
                          OpenStorage::Boxed
                        } else {
                          subject_ev
                            .as_ref()
                            .map(|ev| ev.storage.field(tag_name, bind_idx))
                            .unwrap_or_default()
                        },
                        ..WasmTypeEvidence::contract(chosen)
                      },
                    );
                  }
                }
              } else if matches!(subject_ty.as_deref(), Some(CalcitTypeAnnotation::AnonymousEnum))
                || subject_ev.as_ref().is_some_and(|ev| ev.storage == OpenStorage::Boxed)
              {
                for (bind_idx, binding) in pat_xs.iter().skip(1).enumerate() {
                  let bind_name = match binding {
                    Calcit::Local(CalcitLocal { sym, .. }) | Calcit::Symbol { sym, .. } => sym.as_ref(),
                    _ => continue,
                  };
                  let ev = subject_ev
                    .as_ref()
                    .and_then(|ev| ev.enum_slots.as_ref())
                    .and_then(|shape| shape.known_payload(tag_name, bind_idx))
                    .map(|slot| WasmTypeEvidence {
                      storage: slot.aggregate_storage.clone(),
                      ..WasmTypeEvidence::contract(slot.ty.clone())
                    })
                    .unwrap_or_else(|| WasmTypeEvidence {
                      storage: OpenStorage::Boxed,
                      ..WasmTypeEvidence::contract(resolve_match_payload_type(binding, DYNAMIC_TYPE.clone()))
                    });
                  branch_types.insert(bind_name.to_owned(), ev);
                }
              }
            }
            if let Some(body_ev) = infer_wasm_evidence_in_scope(ctx, body, &branch_types, closures, visiting) {
              if matches!(body_ev.annotation.as_ref(), CalcitTypeAnnotation::Never) {
                continue;
              }
              storage = Some(match storage {
                Some(previous) => previous.join(&body_ev.storage)?,
                None => body_ev.storage.clone(),
              });
              match &mut joined {
                None => joined = Some(body_ev),
                Some(prev) if prev.annotation == body_ev.annotation && prev.scalar_origin == body_ev.scalar_origin => {
                  prev.enum_slots = prev.joined_enum_slots(&body_ev);
                  if prev.literal_fields != body_ev.literal_fields {
                    prev.literal_fields = None;
                  }
                  if prev.codec_hint != body_ev.codec_hint {
                    prev.codec_hint = None;
                  }
                  prev.set_member_types = join_branch_member_types(prev.set_member_types.take(), body_ev.set_member_types);
                  prev.list_element_types = join_branch_member_types(prev.list_element_types.take(), body_ev.list_element_types);
                  prev.element_constructor =
                    ListConstructors::join(prev.element_constructor.as_ref(), body_ev.element_constructor.as_ref());
                  prev.exact_impls = prev.exact_impls && body_ev.exact_impls;
                }
                Some(prev) => {
                  let constructors = ListConstructors::join(prev.element_constructor.as_ref(), body_ev.element_constructor.as_ref());
                  *prev = join_collection_branch_evidences(prev, &body_ev).unwrap_or_else(|| {
                    WasmTypeEvidence::contract(infer_static_type_from_expr(expr).unwrap_or_else(|| DYNAMIC_TYPE.clone()))
                  });
                  prev.element_constructor = constructors;
                }
              }
            } else {
              joined = infer_static_type_from_expr(expr).map(WasmTypeEvidence::contract);
              storage = None;
              break;
            }
          }
          joined
            .or_else(|| infer_static_type_from_expr(expr).map(WasmTypeEvidence::contract))
            .map(|ev| WasmTypeEvidence {
              storage: storage.unwrap_or_default(),
              ..ev
            })
        }
        Calcit::Syntax(CalcitSyntax::CallSpread, _) if items.len() >= 2 => {
          let mut plain = vec![items[1].clone()];
          let mut runtime_spreads = vec![];
          expand_literal_spread_args("spread", &items.drop_left().drop_left().to_vec(), &mut plain, &mut runtime_spreads).ok()?;
          if runtime_spreads.is_empty() {
            infer_wasm_evidence_in_scope(ctx, &Calcit::from(plain), local_types, closures, visiting)
          } else if items.len() >= 4
            && !matches!(items.get(2), Some(Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
            && (direct_definition_reference(&items[1]).as_deref() == Some("calcit.core/dissoc")
              || matches!(items[1], Calcit::Proc(CalcitProc::NativeMapDissoc)))
            && let Some(base_ev) = infer_wasm_evidence_in_scope(ctx, &items[2], local_types, closures, visiting)
            && matches!(
              expand_wasm_value_type(&base_ev.annotation).as_ref(),
              CalcitTypeAnnotation::Map(_, _)
            )
          {
            Some(WasmTypeEvidence {
              annotation: base_ev.annotation,
              set_member_types: base_ev.set_member_types,
              ..WasmTypeEvidence::contract(DYNAMIC_TYPE.clone())
            })
          } else if runtime_spreads.len() == 1
            && matches!(items[1], Calcit::Proc(CalcitProc::NativeListConcat))
            && let Some((_, spread)) = runtime_spreads.first()
            && let Some(spread_ev) = infer_wasm_evidence_in_scope(ctx, spread, local_types, closures, visiting)
          {
            let plain_evs = plain
              .iter()
              .skip(1)
              .map(|arg| infer_wasm_evidence_in_scope(ctx, arg, local_types, closures, visiting))
              .collect::<Option<Vec<_>>>()?;
            let expanded_spread = expand_wasm_value_type(&spread_ev.annotation);
            let spread_elem = match expanded_spread.as_ref() {
              CalcitTypeAnnotation::List(inner) => match expand_wasm_value_type(inner).as_ref() {
                CalcitTypeAnnotation::List(elem) => Some(elem.clone()),
                _ => None,
              },
              CalcitTypeAnnotation::Tuple(slots)
                if slots
                  .iter()
                  .all(|s| matches!(expand_wasm_value_type(s).as_ref(), CalcitTypeAnnotation::List(_))) =>
              {
                let mut joined = calcit_core::calcit::type_annotation::NEVER_TYPE.clone();
                for slot in slots.iter() {
                  if let CalcitTypeAnnotation::List(elem) = expand_wasm_value_type(slot).as_ref() {
                    joined = join_collection_slot_type(&joined, elem);
                  }
                }
                (!slots.is_empty()).then_some(joined)
              }
              _ => None,
            };
            let spread_boxed = matches!(&spread_ev.storage, OpenStorage::Boxed)
              || matches!(&spread_ev.storage, OpenStorage::ListOf(inner) if inner.has_boxed_slots());
            let plain_boxed = plain_evs
              .iter()
              .all(|ev| ev.storage.has_boxed_slots() || !contains_open_dynamic(&ev.annotation));
            if let Some(mut joined_elem) = spread_elem {
              for ev in &plain_evs {
                if let Some(elems) = &ev.list_element_types {
                  for elem in elems {
                    joined_elem = join_collection_slot_type(&joined_elem, elem);
                  }
                } else {
                  let prefix_ty = expand_wasm_value_type(&ev.annotation);
                  let is_empty = ev.set_member_types.as_deref() == Some(&[]);
                  match prefix_ty.as_ref() {
                    CalcitTypeAnnotation::List(elem) => {
                      let eff = effective_collection_slot(elem, is_empty);
                      joined_elem = join_collection_slot_type(&joined_elem, &eff);
                    }
                    CalcitTypeAnnotation::Tuple(slots) => {
                      for slot in slots.iter() {
                        joined_elem = join_collection_slot_type(&joined_elem, slot);
                      }
                    }
                    CalcitTypeAnnotation::Never => {}
                    _ => {
                      joined_elem = DYNAMIC_TYPE.clone();
                    }
                  }
                }
              }
              Some(WasmTypeEvidence {
                storage: if spread_boxed && plain_boxed {
                  OpenStorage::ListOf(Box::new(OpenStorage::Boxed))
                } else {
                  OpenStorage::Unspecified
                },
                ..WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::List(joined_elem)))
              })
            } else {
              None
            }
          } else {
            None
          }
        }
        Calcit::Syntax(CalcitSyntax::UnsafeCoerce, _) if items.len() == 3 => {
          let target = CalcitTypeAnnotation::parse_type_annotation_form(&items[2]);
          let inner = infer_wasm_evidence_in_scope(ctx, &items[1], local_types, closures, visiting)?;
          if matches!(target.as_ref(), CalcitTypeAnnotation::Dynamic) {
            Some(inner)
          } else if inner.annotation == target || inner.annotation.is_proven_for(&target) {
            Some(WasmTypeEvidence {
              annotation: target,
              ..inner
            })
          } else {
            Some(WasmTypeEvidence::contract(target))
          }
        }
        Calcit::Proc(CalcitProc::NativeAssertTraits) if items.len() == 3 => {
          infer_wasm_evidence_in_scope(ctx, &items[1], local_types, closures, visiting)
        }
        Calcit::Syntax(CalcitSyntax::AssertType, _) if items.len() == 3 => {
          let target = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(&items[2], &[]);
          let inner = infer_wasm_evidence_in_scope(ctx, &items[1], local_types, closures, visiting);
          let expanded_target = CalcitTypeAnnotation::expand_schema_alias(&target);
          let scalar_origin = inner.as_ref().and_then(|ev| {
            ev.scalar_origin.clone().or_else(|| {
              let inner_ty = CalcitTypeAnnotation::expand_schema_alias(&ev.annotation);
              if matches!(expanded_target.as_ref(), CalcitTypeAnnotation::Dynamic) {
                proven_disjoint_value_kind(&inner_ty).map(|_| inner_ty)
              } else if expanded_target.resolve_to_enum().is_some_and(|ed| ed.name().ref_str() == "Option") {
                Some(inner_ty)
              } else {
                None
              }
            })
          });
          let set_member_types = inner.as_ref().and_then(|ev| ev.set_member_types.clone()).or_else(|| {
            if matches!(
              expanded_target.as_ref(),
              CalcitTypeAnnotation::Map(_, _) | CalcitTypeAnnotation::Set(_)
            ) && matches!(
              &items[1],
              Calcit::List(xs) if xs.len() == 1 && matches!(xs.first(), Some(Calcit::Proc(CalcitProc::NativeMap | CalcitProc::Set)))
            ) {
              Some(vec![])
            } else {
              None
            }
          });
          let known_function = inner.as_ref().and_then(|ev| ev.known_function.clone());
          let storage = inner
            .as_ref()
            .and_then(|ev| {
              let is_boxable_list = matches!(expanded_target.as_ref(), CalcitTypeAnnotation::List(_)) && {
                let ty = expand_wasm_value_type(ev.scalar_origin.as_ref().unwrap_or(&ev.annotation));
                if matches!(&items[1], Calcit::Proc(CalcitProc::List)) {
                  true
                } else if let Calcit::List(inner_items) = &items[1]
                  && matches!(inner_items.first(), Some(Calcit::Proc(CalcitProc::List)))
                {
                  inner_items
                    .iter()
                    .skip(1)
                    .all(|item| expr_and_evidence_boxable_as_boxed_in_scope(ctx, item, local_types, closures, visiting))
                } else {
                  matches!(
                    ty.as_ref(),
                    CalcitTypeAnnotation::Tuple(_) | CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Never
                  ) && type_is_boxable_closed(&ty)
                }
              };
              let is_boxable_map = matches!(expanded_target.as_ref(), CalcitTypeAnnotation::Map(_, _)) && {
                let ty = expand_wasm_value_type(ev.scalar_origin.as_ref().unwrap_or(&ev.annotation));
                if matches!(&items[1], Calcit::Proc(CalcitProc::NativeMap)) {
                  true
                } else if let Calcit::List(inner_items) = &items[1]
                  && matches!(inner_items.first(), Some(Calcit::Proc(CalcitProc::NativeMap)))
                  && (inner_items.len() - 1).is_multiple_of(2)
                {
                  inner_items
                    .iter()
                    .skip(1)
                    .step_by(2)
                    .zip(inner_items.iter().skip(2).step_by(2))
                    .all(|(k, v)| {
                      expr_and_evidence_boxable_as_boxed_in_scope(ctx, k, local_types, closures, visiting)
                        && expr_and_evidence_boxable_as_boxed_in_scope(ctx, v, local_types, closures, visiting)
                    })
                } else {
                  matches!(ty.as_ref(), CalcitTypeAnnotation::Map(_, _) | CalcitTypeAnnotation::Never)
                    && (type_is_boxable_closed_with_hint(&ty, ev.codec_hint.as_ref())
                      || super::literal_fields_are_boxable(ev.literal_fields.as_ref()))
                }
              };
              assert_type_target_open_storage_from_flags(&ev.storage, expanded_target.as_ref(), || is_boxable_list, || is_boxable_map)
            })
            .unwrap_or_default();
          let strict_safe_list_header = inner
            .as_ref()
            .is_some_and(|ev| ev.strict_safe_list_header && matches!(expanded_target.as_ref(), CalcitTypeAnnotation::List(_)));
          Some(WasmTypeEvidence {
            storage,
            annotation: target,
            literal_fields: inner.as_ref().and_then(|ev| ev.literal_fields.clone()),
            codec_hint: inner.as_ref().and_then(|ev| ev.codec_hint.clone()),
            set_member_types,
            list_element_types: None,
            element_constructor: None,
            enum_slots: inner.as_ref().and_then(|ev| ev.enum_slots.clone()),
            scalar_origin,
            known_function,
            exact_impls: inner.is_some_and(|ev| ev.exact_impls),
            strict_safe_list_header,
          })
        }
        Calcit::Syntax(CalcitSyntax::DynBox, _) if items.len() == 3 => {
          let file_ns = ctx
            .specialization_stack
            .last()
            .and_then(|qualified| qualified.rsplit_once('/').map(|(ns, _)| ns))
            .unwrap_or(&ctx.source_ns);
          dyn_trait::resolve_wasm_trait_def(&items[2], file_ns)
            .ok()
            .map(|trait_def| WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::DynTrait(trait_def))))
        }
        Calcit::Syntax(CalcitSyntax::EncodeMapAs, _) => {
          let target = resolve_codec_target_annotation(items)?;
          let expanded_target = expand_wasm_value_type(&target);
          let mut annotation = infer_encoded_map_type(&target);
          let mut codec_hint = infer_encoded_codec_hint(&target);
          if let Some(target_def) = expanded_target.resolve_to_struct()
            && target_def.generics.is_empty()
            && let Some(input_expr) = items.get(1)
            && let Some(input_ev) = infer_wasm_evidence_in_scope(ctx, input_expr, local_types, closures, visiting)
            && let Some(hint) = input_ev.codec_hint.as_ref()
            && let Some(hint_def) = hint.resolve_to_struct()
            && hint_def.name == target_def.name
            && hint_def.fields == target_def.fields
          {
            codec_hint = infer_encoded_codec_hint(hint);
          }
          if let Some(enum_def) = expanded_target.resolve_to_enum()
            && enum_def.name().ref_str() == "Option"
            && let CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args) = expanded_target.as_ref()
            && args.len() == 1
            && let Some(input_expr) = items.get(1)
          {
            let inner_option = args[0]
              .resolve_to_enum()
              .is_some_and(|inner_def| inner_def.name().ref_str() == "Option");
            if !inner_option {
              if is_option_none_expr(input_expr) {
                annotation = expanded_target.clone();
              } else if let Some(payload_expr) = option_some_payload_expr(input_expr) {
                let expanded_arg0 = expand_wasm_value_type(&args[0]);
                if matches!(expanded_arg0.as_ref(), CalcitTypeAnnotation::Dynamic) {
                  if let Some(payload_ev) = infer_wasm_evidence_in_scope(ctx, payload_expr, local_types, closures, visiting) {
                    let payload_is_option = payload_ev
                      .annotation
                      .resolve_to_enum()
                      .is_some_and(|e| e.name().ref_str() == "Option");
                    if payload_is_option {
                      annotation = expanded_target.clone();
                    } else {
                      annotation = infer_encoded_map_type(&payload_ev.annotation);
                      codec_hint = infer_encoded_codec_hint(payload_ev.codec_hint.as_ref().unwrap_or(&payload_ev.annotation));
                    }
                  }
                } else {
                  annotation = infer_encoded_map_type(&args[0]);
                  codec_hint = infer_encoded_codec_hint(&args[0]);
                }
              }
            }
          }
          Some(WasmTypeEvidence {
            annotation,
            codec_hint: Some(codec_hint),
            ..WasmTypeEvidence::contract(DYNAMIC_TYPE.clone())
          })
        }
        Calcit::Syntax(CalcitSyntax::DecodeMapAs | CalcitSyntax::ParseCirruEdnAs, _) => {
          let target = resolve_codec_target_annotation(items)?;
          Some(WasmTypeEvidence::contract(target))
        }
        Calcit::Syntax(CalcitSyntax::TryDecodeMapAs | CalcitSyntax::TryParseCirruEdnAs, _) => {
          let target = resolve_codec_target_annotation(items)?;
          Some(WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::TypeRef(
            Arc::from("calcit.core/Result"),
            Arc::new(vec![target, Arc::new(CalcitTypeAnnotation::String)]),
          ))))
        }
        Calcit::Method(name, MethodKind::Invoke(_)) => {
          let receiver = infer_wasm_evidence_in_scope(ctx, items.get(1)?, local_types, closures, visiting)?;
          if let Some(callable) = resolve_runtime_method_callable(
            &receiver.annotation,
            has_effective_exact_impls(ctx, &receiver),
            name,
            &ctx.source_ns,
          )
          .ok()
          .flatten()
          {
            let mut direct = vec![callable];
            direct.extend(items.iter().skip(1).cloned());
            infer_wasm_evidence_in_scope(ctx, &Calcit::from(direct), local_types, closures, visiting)
          } else if name.as_ref() == "assoc"
            && (receiver.storage == OpenStorage::Boxed
              || receiver.storage.map_has_boxed_values()
              || matches!(&receiver.storage, OpenStorage::ListOf(inner) if matches!(inner.as_ref(), OpenStorage::Boxed)))
          {
            Some(WasmTypeEvidence {
              storage: receiver.storage,
              ..WasmTypeEvidence::contract(infer_static_type_from_expr(expr).unwrap_or_else(|| DYNAMIC_TYPE.clone()))
            })
          } else {
            None
          }
        }
        Calcit::Local(local) => infer_local_call_result(ctx, local.sym.as_ref(), items, local_types, closures, visiting),
        Calcit::Symbol { sym, .. } if closures.contains_key(sym.as_ref()) || local_types.contains_key(sym.as_ref()) => {
          infer_local_call_result(ctx, sym.as_ref(), items, local_types, closures, visiting)
        }
        head
          if (matches!(head, Calcit::List(_))
            || matches!(
              head,
              Calcit::Fn { info, .. }
                if info.def_ref.is_none()
                  && !ctx.static_fn_defs.contains_key(&format!("{}/{}", info.def_ns, info.name))
                  && !(info.def_ns.as_ref() == calcit_core::calcit::CORE_NS
                    && !info.name.is_empty()
                    && !info.name.starts_with('%')
                    && !info.name.starts_with("fn:"))
            ))
            && direct_definition_reference(head).is_none() =>
        {
          let closure = resolve_inline_closure_in_scope(ctx, head, local_types, closures)?;
          infer_inline_closure_result(ctx, &closure, &items.drop_left().to_vec(), local_types, closures, visiting)
        }
        Calcit::Import(_) | Calcit::Symbol { .. } | Calcit::Fn { .. } => {
          let aliased_proc = match head {
            Calcit::Import(import) => {
              let qualified = format!("{}/{}", import.ns, import.def);
              if import.ns.as_ref() == calcit_core::calcit::CORE_NS && import.def.as_ref() == "'" {
                Some(CalcitProc::List)
              } else if let Some(Calcit::Proc(proc)) = ctx.value_imports.get(&qualified) {
                Some(*proc)
              } else {
                None
              }
            }
            Calcit::Symbol { sym, info, .. }
              if !local_types.contains_key(sym.as_ref())
                && !ctx.locals.contains_key(sym.as_ref())
                && !closures.contains_key(sym.as_ref()) =>
            {
              let qualified = format!("{}/{}", info.at_ns, sym);
              if info.at_ns.as_ref() == calcit_core::calcit::CORE_NS && sym.as_ref() == "'" {
                Some(CalcitProc::List)
              } else if let Some(Calcit::Proc(proc)) = ctx.value_imports.get(&qualified) {
                Some(*proc)
              } else {
                None
              }
            }
            _ => None,
          };
          if let Some(proc) = aliased_proc {
            let mut rewritten = vec![Calcit::Proc(proc)];
            rewritten.extend(items.iter().skip(1).cloned());
            return infer_wasm_evidence_in_scope(ctx, &Calcit::from(rewritten), local_types, closures, visiting);
          }
          let def_name = match head {
            Calcit::Import(import) if import.ns.as_ref() == calcit_core::calcit::CORE_NS => Some(import.def.as_ref()),
            Calcit::Symbol { sym, info, .. }
              if info.at_ns.as_ref() == calcit_core::calcit::CORE_NS
                && !local_types.contains_key(sym.as_ref())
                && !ctx.locals.contains_key(sym.as_ref())
                && !closures.contains_key(sym.as_ref()) =>
            {
              Some(sym.as_ref())
            }
            Calcit::Fn { info, .. } => {
              if let Some(def_ref) = &info.def_ref
                && def_ref.def_ns.as_ref() == calcit_core::calcit::CORE_NS
              {
                Some(def_ref.def_name.as_ref())
              } else if info.def_ns.as_ref() == calcit_core::calcit::CORE_NS {
                Some(info.name.as_ref())
              } else {
                None
              }
            }
            _ => None,
          };
          if def_name == Some("concat")
            && let Some(concat_ev) = infer_list_concat_evidence(ctx, &items.drop_left().to_vec(), local_types, closures, visiting)
          {
            return Some(concat_ev);
          }
          if def_name == Some("enum-definition") {
            let annotation = infer_static_type_from_expr(expr)
              .filter(|ty| !nil_type_evidence_is_open(&expand_wasm_value_type(ty)))
              .unwrap_or_else(|| {
                Arc::new(CalcitTypeAnnotation::TypeRef(
                  Arc::from("calcit.core/Option"),
                  Arc::new(vec![Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("enum-def"))))]),
                ))
              });
            return Some(WasmTypeEvidence::contract(annotation));
          }
          if def_name == Some("pairs-map")
            && let Some(arg0) = items.get(1)
            && let Some(kv_pairs) = maps::extract_pairs_list_key_val_exprs(arg0)
          {
            let never = calcit_core::calcit::type_annotation::NEVER_TYPE.clone();
            if kv_pairs.is_empty() {
              return Some(WasmTypeEvidence {
                annotation: Arc::new(CalcitTypeAnnotation::Map(never.clone(), never)),
                set_member_types: Some(vec![]),
                ..WasmTypeEvidence::contract(DYNAMIC_TYPE.clone())
              });
            }
            let key_evs: Vec<WasmTypeEvidence> = kv_pairs
              .iter()
              .map(|(k, _)| {
                infer_wasm_evidence_in_scope(ctx, k, local_types, closures, visiting)
                  .unwrap_or_else(|| WasmTypeEvidence::contract(DYNAMIC_TYPE.clone()))
              })
              .collect();
            let key_types: Vec<Arc<CalcitTypeAnnotation>> = key_evs
              .iter()
              .map(|k_ev| CalcitTypeAnnotation::expand_schema_alias(&k_ev.annotation))
              .collect();
            let values = map_value_evidence(ctx, &kv_pairs, local_types, closures, visiting);
            let inferred_k = if let Some(first_k) = key_types.first()
              && key_types.iter().all(|k| k == first_k)
            {
              first_k.clone()
            } else {
              key_types.iter().fold(never.clone(), |acc, k| join_collection_slot_type(&acc, k))
            };
            let inferred_v = values.iter().fold(never, |acc, value| {
              join_collection_slot_type(&acc, &expand_wasm_value_type(&value.annotation))
            });
            let refine_slot = |static_slot: &Arc<CalcitTypeAnnotation>, inferred: &Arc<CalcitTypeAnnotation>| {
              if (nil_type_evidence_is_open(&expand_wasm_value_type(static_slot)) || static_slot.contains_type_var())
                && !inferred.contains_type_var()
                && !nil_type_evidence_is_open(&expand_wasm_value_type(inferred))
              {
                inferred.clone()
              } else {
                static_slot.clone()
              }
            };
            let annotation = match infer_static_type_from_expr(expr) {
              Some(static_ty) => match CalcitTypeAnnotation::expand_schema_alias(&static_ty).as_ref() {
                CalcitTypeAnnotation::Map(sk, sv) => Arc::new(CalcitTypeAnnotation::Map(
                  refine_slot(sk, &inferred_k),
                  refine_slot(sv, &inferred_v),
                )),
                _ => static_ty,
              },
              None => Arc::new(CalcitTypeAnnotation::Map(inferred_k, inferred_v)),
            };
            let codec_hint = literal_tag_map_codec_hint(&kv_pairs, &values, &annotation);
            let storage = match OpenStorage::map_value_storage(
              &values,
              kv_pairs.iter().all(|(_, v)| OpenStorage::literal_scalar(v)),
              kv_pairs.iter().all(|(k, _)| matches!(k, Calcit::Tag(_))),
            ) {
              Some(OpenStorage::Unspecified) | None => OpenStorage::Unspecified,
              Some(item) => OpenStorage::MapValues(Box::new(item)),
            };
            return Some(WasmTypeEvidence {
              literal_fields: literal_fields(&kv_pairs, &values),
              storage,
              annotation,
              codec_hint,
              set_member_types: Some(key_types),
              ..WasmTypeEvidence::contract(DYNAMIC_TYPE.clone())
            });
          }
          let Some(mut ev) = infer_wasm_callable_result(ctx, expr, &items.drop_left().to_vec(), local_types, closures, visiting)
            .or_else(|| {
              (def_name == Some("merge"))
                .then(|| WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Map(DYNAMIC_TYPE.clone(), DYNAMIC_TYPE.clone()))))
            })
          else {
            if def_name == Some("dissoc")
              && items.len() > 1
              && let Some(base_ev) = infer_wasm_evidence_in_scope(ctx, &items[1], local_types, closures, visiting)
              && matches!(
                expand_wasm_value_type(&base_ev.annotation).as_ref(),
                CalcitTypeAnnotation::Map(_, _) | CalcitTypeAnnotation::List(_)
              )
            {
              return Some(WasmTypeEvidence {
                annotation: base_ev.annotation,
                storage: base_ev.storage,
                set_member_types: base_ev.set_member_types,
                ..WasmTypeEvidence::contract(DYNAMIC_TYPE.clone())
              });
            }
            return None;
          };
          if matches!(def_name, Some("result:unwrap-or" | "option:unwrap-or"))
            && let Some(arg0) = items.get(1)
            && let Some(arg_ev) = infer_wasm_evidence_in_scope(ctx, arg0, local_types, closures, visiting)
          {
            if arg_ev.codec_hint.is_some() {
              ev.codec_hint = arg_ev.codec_hint;
            }
            let payload_tag = if def_name == Some("result:unwrap-or") { "ok" } else { "some" };
            let fallback_ev = items
              .get(2)
              .and_then(|arg1| infer_wasm_evidence_in_scope(ctx, arg1, local_types, closures, visiting));
            if nil_type_evidence_is_open(&ev.annotation)
              && ev.storage == OpenStorage::Unspecified
              && (arg_ev.storage == OpenStorage::Boxed
                || arg_ev.storage.field(payload_tag, 0) == OpenStorage::Boxed
                || fallback_ev.as_ref().is_some_and(|fb| fb.storage == OpenStorage::Boxed))
            {
              ev.storage = OpenStorage::Boxed;
            }
            if nil_type_evidence_is_open(&ev.annotation)
              && let Some(fallback_ev) = fallback_ev
            {
              let expanded_arg0 = expand_wasm_value_type(&arg_ev.annotation);
              if let CalcitTypeAnnotation::Enum(_, type_args) | CalcitTypeAnnotation::TypeRef(_, type_args) = expanded_arg0.as_ref()
                && let Some(payload_ty) = type_args.first()
              {
                let t0 = expand_wasm_value_type(payload_ty);
                let t1 = expand_wasm_value_type(&fallback_ev.annotation);
                if t0 == t1 || t1.is_proven_for(&t0) {
                  ev.annotation = t0;
                } else if t0.is_proven_for(&t1) {
                  ev.annotation = t1;
                }
              }
            }
          } else if matches!(def_name, Some("&map:empty" | "&set:empty" | "empty"))
            && items.len() == 2
            && let Some(arg_ev) = infer_wasm_evidence_in_scope(ctx, &items[1], local_types, closures, visiting)
          {
            let expanded_arg = CalcitTypeAnnotation::expand_schema_alias(&arg_ev.annotation);
            let is_collection = match def_name {
              Some("&map:empty") => matches!(expanded_arg.as_ref(), CalcitTypeAnnotation::Map(_, _)),
              Some("&set:empty") => matches!(expanded_arg.as_ref(), CalcitTypeAnnotation::Set(_)),
              _ => matches!(
                expanded_arg.as_ref(),
                CalcitTypeAnnotation::Map(_, _) | CalcitTypeAnnotation::Set(_)
              ),
            };
            if is_collection {
              if ev.annotation.contains_type_var() && !arg_ev.annotation.contains_type_var() {
                ev.annotation = arg_ev.annotation;
              }
              ev.set_member_types = Some(vec![]);
            }
          } else if matches!(def_name, Some("include" | "exclude" | "assoc" | "dissoc"))
            && items.len() > 1
            && let Some(base_ev) = infer_wasm_evidence_in_scope(ctx, &items[1], local_types, closures, visiting)
          {
            let base_is_empty = base_ev.set_member_types.as_deref() == Some(&[]);
            let mut combined = base_ev.set_member_types.unwrap_or_else(|| {
              let expanded_base = CalcitTypeAnnotation::expand_schema_alias(&base_ev.annotation);
              match expanded_base.as_ref() {
                CalcitTypeAnnotation::Set(k) | CalcitTypeAnnotation::Map(k, _) => {
                  let k_exp = CalcitTypeAnnotation::expand_schema_alias(k);
                  if matches!(k_exp.as_ref(), CalcitTypeAnnotation::Never) {
                    vec![]
                  } else {
                    vec![k_exp]
                  }
                }
                _ => vec![DYNAMIC_TYPE.clone()],
              }
            });
            if def_name == Some("include") {
              for arg in items.iter().skip(2) {
                let elem_ty = infer_wasm_evidence_in_scope(ctx, arg, local_types, closures, visiting)
                  .map(|e| CalcitTypeAnnotation::expand_schema_alias(&e.annotation))
                  .unwrap_or_else(|| DYNAMIC_TYPE.clone());
                combined.push(elem_ty);
              }
            } else if def_name == Some("assoc") && items.len() >= 4 {
              let expanded_base = CalcitTypeAnnotation::expand_schema_alias(&base_ev.annotation);
              let mut map_ann = match expanded_base.as_ref() {
                CalcitTypeAnnotation::Map(base_k, base_v) => Some((
                  effective_collection_slot(base_k, base_is_empty),
                  effective_collection_slot(base_v, base_is_empty),
                )),
                _ => None,
              };
              let mut rest = items.iter().skip(2);
              let mut all_boxable = true;
              while let Some(key_expr) = rest.next() {
                let key_ev = infer_wasm_evidence_in_scope(ctx, key_expr, local_types, closures, visiting);
                let key_ty = key_ev
                  .as_ref()
                  .map(|e| CalcitTypeAnnotation::expand_schema_alias(&e.annotation))
                  .unwrap_or_else(|| DYNAMIC_TYPE.clone());
                combined.push(key_ty.clone());
                all_boxable &= match key_ev.as_ref() {
                  Some(ev) => expr_with_evidence_boxable_as_boxed_in_scope(ctx, key_expr, ev, local_types, closures, visiting),
                  None => literal_container_boxable_as_boxed(ctx, key_expr, local_types, closures, visiting).unwrap_or(false),
                };
                if let Some(val_expr) = rest.next() {
                  let val_ev = infer_wasm_evidence_in_scope(ctx, val_expr, local_types, closures, visiting);
                  let val_ty = val_ev
                    .as_ref()
                    .map(|e| CalcitTypeAnnotation::expand_schema_alias(&e.annotation))
                    .unwrap_or_else(|| DYNAMIC_TYPE.clone());
                  all_boxable &= match val_ev.as_ref() {
                    Some(ev) => expr_with_evidence_boxable_as_boxed_in_scope(ctx, val_expr, ev, local_types, closures, visiting),
                    None => literal_container_boxable_as_boxed(ctx, val_expr, local_types, closures, visiting).unwrap_or(false),
                  };
                  if let Some((k_acc, v_acc)) = &mut map_ann {
                    *k_acc = join_collection_slot_type(k_acc, &key_ty);
                    *v_acc = join_collection_slot_type(v_acc, &val_ty);
                  }
                }
              }
              if let Some((k_ty, v_ty)) = map_ann
                && nil_type_evidence_is_open(&ev.annotation)
              {
                ev.annotation = Arc::new(CalcitTypeAnnotation::Map(k_ty, v_ty));
              } else if matches!(expanded_base.as_ref(), CalcitTypeAnnotation::List(_)) && nil_type_evidence_is_open(&ev.annotation) {
                ev.annotation = base_ev.annotation.clone();
              }
              if ev.storage == OpenStorage::Unspecified
                && all_boxable
                && (base_ev.storage == OpenStorage::Boxed
                  || base_ev.storage.map_has_boxed_values()
                  || matches!(&base_ev.storage, OpenStorage::ListOf(inner) if **inner == OpenStorage::Boxed))
              {
                ev.storage = base_ev.storage.clone();
              }
            }
            if def_name == Some("dissoc")
              && nil_type_evidence_is_open(&ev.annotation)
              && matches!(
                expand_wasm_value_type(&base_ev.annotation).as_ref(),
                CalcitTypeAnnotation::Map(_, _) | CalcitTypeAnnotation::List(_)
              )
            {
              ev.annotation = base_ev.annotation;
            }
            if def_name == Some("dissoc") && ev.storage == OpenStorage::Unspecified {
              ev.storage = base_ev.storage;
            }
            ev.set_member_types = Some(combined);
          } else if matches!(def_name, Some("merge" | "union" | "difference" | "intersection")) && items.len() > 1 {
            let is_map_op = def_name == Some("merge");
            let mut joined_map: Option<(Arc<CalcitTypeAnnotation>, Arc<CalcitTypeAnnotation>)> = None;
            let mut map_types_known = is_map_op;
            let mut boxed_values = false;
            let mut combined = Vec::new();
            let mut all_known = true;
            for arg in items.iter().skip(1) {
              if let Some(arg_ev) = infer_wasm_evidence_in_scope(ctx, arg, local_types, closures, visiting) {
                boxed_values |= is_map_op && arg_ev.storage.map_has_boxed_values();
                if map_types_known && !join_merge_map_operand(&mut joined_map, &arg_ev) {
                  map_types_known = false;
                }
                if let Some(members) = arg_ev.set_member_types {
                  combined.extend(members);
                  continue;
                }
                let expanded_arg = CalcitTypeAnnotation::expand_schema_alias(&arg_ev.annotation);
                match expanded_arg.as_ref() {
                  CalcitTypeAnnotation::Map(k, _) | CalcitTypeAnnotation::Set(k) => {
                    let k_exp = CalcitTypeAnnotation::expand_schema_alias(k);
                    if !matches!(k_exp.as_ref(), CalcitTypeAnnotation::Never) {
                      combined.push(k_exp);
                    }
                    continue;
                  }
                  _ => {}
                }
              }
              all_known = false;
              map_types_known = false;
              break;
            }
            if boxed_values {
              ev.storage = OpenStorage::MapValues(Box::new(OpenStorage::Boxed));
            }
            if all_known {
              if combined.is_empty() {
                let never = calcit_core::calcit::type_annotation::NEVER_TYPE.clone();
                if is_map_op {
                  ev.annotation = Arc::new(CalcitTypeAnnotation::Map(never.clone(), never));
                } else {
                  ev.annotation = Arc::new(CalcitTypeAnnotation::Set(never));
                }
              } else if map_types_known && let Some((k_ty, v_ty)) = joined_map {
                ev.annotation = Arc::new(CalcitTypeAnnotation::Map(k_ty, v_ty));
              }
              ev.set_member_types = Some(combined);
            } else if map_types_known && let Some((k_ty, v_ty)) = joined_map {
              ev.annotation = Arc::new(CalcitTypeAnnotation::Map(k_ty, v_ty));
            }
          } else if matches!(def_name, Some("map" | "&list:map"))
            && items.len() == 3
            && let Some(base_ev) = infer_wasm_evidence_in_scope(ctx, &items[1], local_types, closures, visiting)
            && (base_ev.storage == OpenStorage::Boxed
              || matches!(&base_ev.storage, OpenStorage::ListOf(inner) if inner.has_boxed_slots()))
          {
            let callee_returns_list_of_boxed = direct_definition_reference(&items[2])
              .and_then(|q| ctx.static_fn_defs.get(&q))
              .is_some_and(|def| def.recursive_name.is_some() || def.open_dynamic_cycle);
            if callee_returns_list_of_boxed {
              ev.storage = OpenStorage::ListOf(Box::new(OpenStorage::ListOf(Box::new(OpenStorage::Boxed))));
            } else if ev.storage == OpenStorage::Unspecified {
              ev.storage = OpenStorage::ListOf(Box::new(OpenStorage::Boxed));
            }
          }
          Some(ev)
        }
        Calcit::Proc(proc) => {
          if matches!(proc, CalcitProc::List) {
            let mut storage = Vec::with_capacity(items.len() - 1);
            let mut elem_types = Vec::with_capacity(items.len().saturating_sub(1));
            let mut elem_hints = Vec::with_capacity(items.len().saturating_sub(1));
            let mut element_constructor = Some(ListConstructors::Empty);
            let mut any_elem_has_codec_hint = false;
            let mut all_elems_known = true;
            let mut combined_collection_members = Vec::new();
            let mut all_collection_members_known = items.len() > 1;
            for item in items.iter().skip(1) {
              if let Some(ev) = infer_wasm_evidence_in_scope(ctx, item, local_types, closures, visiting) {
                let next = ev
                  .enum_slots
                  .as_ref()
                  .filter(|_| ev.has_nominal_enum_type())
                  .map(|shape| ListConstructors::EnumElements(Arc::new((ev.annotation.clone(), shape.clone()))));
                element_constructor = ListConstructors::join(element_constructor.as_ref(), next.as_ref());
                storage.push(ev.storage.clone());
                let expanded = expand_wasm_value_type(&ev.annotation);
                if matches!(expanded.as_ref(), CalcitTypeAnnotation::Dynamic) {
                  all_elems_known = false;
                }
                if ev.codec_hint.is_some() {
                  any_elem_has_codec_hint = true;
                }
                let item_hint = ev
                  .codec_hint
                  .as_ref()
                  .map(expand_wasm_value_type)
                  .unwrap_or_else(|| expanded.clone());
                elem_hints.push(item_hint);
                if let Some(members) = ev.set_member_types {
                  combined_collection_members.extend(members);
                } else {
                  match expanded.as_ref() {
                    CalcitTypeAnnotation::Map(k, _) | CalcitTypeAnnotation::Set(k) => {
                      let k_exp = CalcitTypeAnnotation::expand_schema_alias(k);
                      if !matches!(k_exp.as_ref(), CalcitTypeAnnotation::Never) {
                        combined_collection_members.push(k_exp);
                      }
                    }
                    _ => {
                      all_collection_members_known = false;
                    }
                  }
                }
                elem_types.push(expanded);
              } else {
                all_elems_known = false;
                all_collection_members_known = false;
                element_constructor = None;
                storage.push(OpenStorage::Unspecified);
                elem_types.push(DYNAMIC_TYPE.clone());
                elem_hints.push(DYNAMIC_TYPE.clone());
              }
            }
            let list_codec_hint = (any_elem_has_codec_hint && !elem_hints.is_empty()).then(|| {
              if elem_hints.iter().all(|h| h == &elem_hints[0]) {
                Arc::new(CalcitTypeAnnotation::List(elem_hints[0].clone()))
              } else {
                Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(elem_hints)))
              }
            });
            let annotation = if items.len() == 1 {
              Arc::new(CalcitTypeAnnotation::List(calcit_core::calcit::type_annotation::NEVER_TYPE.clone()))
            } else {
              let static_ty =
                infer_static_type_from_expr(expr).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::List(DYNAMIC_TYPE.clone())));
              let inner_is_erased_family = |ty: &Arc<CalcitTypeAnnotation>| {
                wasm_type_requires_scalar_specialization(ty)
                  || matches!(expand_wasm_value_type(ty).as_ref(), CalcitTypeAnnotation::AnonymousEnum)
              };
              let preserves_tuple_slots = (matches!(
                static_ty.as_ref(),
                CalcitTypeAnnotation::List(inner) if inner_is_erased_family(inner)
              ) && all_elems_known
                && !all_collection_members_known
                && elem_types.iter().any(|e| !inner_is_erased_family(e)))
                || (matches!(
                  static_ty.as_ref(),
                  CalcitTypeAnnotation::Tuple(slots)
                    if static_ty.contains_type_var()
                      || slots.iter().any(|slot| nil_type_evidence_is_open(&expand_wasm_value_type(slot)))
                ) && all_elems_known);
              if preserves_tuple_slots {
                Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(elem_types)))
              } else if matches!(
                static_ty.as_ref(),
                CalcitTypeAnnotation::List(inner) if {
                  let exp_inner = expand_wasm_value_type(inner);
                  matches!(exp_inner.as_ref(), CalcitTypeAnnotation::Never | CalcitTypeAnnotation::AnonymousEnum)
                    || nil_type_evidence_is_open(&exp_inner)
                    || matches!(
                      (exp_inner.as_ref(), elem_types.first().map(|e| e.as_ref())),
                      (CalcitTypeAnnotation::List(list_elem), Some(CalcitTypeAnnotation::Tuple(_)))
                        if nil_type_evidence_is_open(&expand_wasm_value_type(list_elem))
                    )
                }
              ) && all_elems_known
                && elem_types
                  .first()
                  .is_some_and(|first| !first.contains_type_var() && elem_types.iter().all(|t| t == first))
              {
                Arc::new(CalcitTypeAnnotation::List(elem_types[0].clone()))
              } else {
                static_ty
              }
            };
            let has_boxed_elem = storage.contains(&OpenStorage::Boxed);
            return Some(WasmTypeEvidence {
              annotation,
              storage: if has_boxed_elem && !all_elems_known {
                OpenStorage::ListOf(Box::new(OpenStorage::Boxed))
              } else if storage.iter().any(|item| *item != OpenStorage::Unspecified) {
                OpenStorage::List(storage.into())
              } else {
                OpenStorage::Unspecified
              },
              element_constructor,
              codec_hint: list_codec_hint,
              set_member_types: all_collection_members_known.then_some(combined_collection_members),
              ..WasmTypeEvidence::contract(DYNAMIC_TYPE.clone())
            });
          }
          if matches!(proc, CalcitProc::NativeMapDiffTriple)
            && items.len() == 3
            && let Some(a) = infer_wasm_evidence_in_scope(ctx, &items[1], local_types, closures, visiting)
            && let Some(b) = infer_wasm_evidence_in_scope(ctx, &items[2], local_types, closures, visiting)
            && let (CalcitTypeAnnotation::Map(ak, av), CalcitTypeAnnotation::Map(bk, bv)) = (
              expand_wasm_value_type(&a.annotation).as_ref(),
              expand_wasm_value_type(&b.annotation).as_ref(),
            )
          {
            let values = |ev: &WasmTypeEvidence| match &ev.storage {
              OpenStorage::Boxed => OpenStorage::Boxed,
              OpenStorage::MapValues(slot) => *slot.clone(),
              _ => OpenStorage::Unspecified,
            };
            let key = if a.storage == OpenStorage::Boxed || maps::diff_keys_are_nil_and_tag(&a) {
              OpenStorage::Boxed
            } else {
              OpenStorage::Unspecified
            };
            let row = OpenStorage::List(vec![key, values(&a), values(&b)].into());
            let storage =
              OpenStorage::List(vec![OpenStorage::Unspecified, b.storage.clone(), OpenStorage::ListOf(Box::new(row))].into());
            let tuple = |slots| Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(slots)));
            let element_constructor = a.literal_fields.as_ref().zip(b.literal_fields.as_ref()).map(|(left, right)| {
              let rows: std::collections::BTreeMap<_, _> = left
                .iter()
                .filter_map(|(key, field)| Some((key.clone(), [field.clone(), right.get(key)?.clone()])))
                .collect();
              let common = if rows.is_empty() {
                ListConstructors::Empty
              } else {
                ListConstructors::RowsByTag(Arc::new(rows))
              };
              ListConstructors::AtIndex(2, Box::new(common))
            });
            let row_ty = tuple(vec![ak.clone(), av.clone(), bv.clone()]);
            let annotation = tuple(vec![
              Arc::new(CalcitTypeAnnotation::Set(ak.clone())),
              Arc::new(CalcitTypeAnnotation::Map(bk.clone(), bv.clone())),
              Arc::new(CalcitTypeAnnotation::List(row_ty)),
            ]);
            return Some(WasmTypeEvidence {
              element_constructor,
              storage,
              ..WasmTypeEvidence::contract(annotation)
            });
          }
          if matches!(proc, CalcitProc::NativeEnum) {
            let slots = items
              .iter()
              .skip(1)
              .enumerate()
              .map(|(slot_idx, field)| {
                let field_ev = infer_wasm_evidence_in_scope(ctx, field, local_types, closures, visiting);
                let ty = field_ev.as_ref().map_or_else(|| DYNAMIC_TYPE.clone(), |ev| ev.annotation.clone());
                let expanded = expand_wasm_value_type(&ty);
                let is_boxed_scalar = slot_idx > 0
                  && (proven_scalar_kind(&expanded).is_some()
                    || matches!(
                      expanded.as_ref(),
                      CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred)
                        if matches!(expand_wasm_value_type(inner).as_ref(), CalcitTypeAnnotation::Tag)
                    ));
                EnumSlotEvidence {
                  ty,
                  aggregate_storage: field_ev.map_or(OpenStorage::Unspecified, |ev| ev.storage),
                  boxed_by_constructor: is_boxed_scalar,
                }
              })
              .collect();
            return Some(WasmTypeEvidence {
              enum_slots: Some(EnumConstructorShape::Fixed { slots, tag: None }),
              ..WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::AnonymousEnum))
            });
          }
          if matches!(proc, CalcitProc::NativeEnumParams)
            && let Some(receiver) = infer_wasm_evidence_in_scope(ctx, items.get(1)?, local_types, closures, visiting)
          {
            if let Some((list, _)) = receiver.projected_enum_list() {
              return Some(WasmTypeEvidence::contract(list));
            }
            if receiver.storage == OpenStorage::Boxed {
              return Some(WasmTypeEvidence {
                storage: OpenStorage::Boxed,
                ..WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::List(DYNAMIC_TYPE.clone())))
              });
            }
          }
          if matches!(proc, CalcitProc::NativeEnumNth) && matches!(items.get(2), Some(Calcit::Number(n)) if *n == 0.0) {
            let receiver = items.get(1)?;
            if let Some(ev) = infer_wasm_evidence_in_scope(ctx, receiver, local_types, closures, visiting) {
              if ev.has_nominal_enum_type()
                || ev
                  .enum_slots
                  .as_ref()
                  .and_then(|shape| shape.fixed_slots()?.first())
                  .is_some_and(|head| matches!(head.ty.as_ref(), CalcitTypeAnnotation::Tag))
              {
                return Some(WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Tag)));
              }
              if ev.storage == OpenStorage::Boxed {
                return Some(WasmTypeEvidence {
                  storage: OpenStorage::Boxed,
                  ..WasmTypeEvidence::contract(DYNAMIC_TYPE.clone())
                });
              }
            }
            if let Calcit::List(constructor) = receiver
              && let Some(Calcit::Proc(CalcitProc::NativeEnum)) = constructor.first()
              && let Some(head) = constructor.get(1)
            {
              return infer_wasm_evidence_in_scope(ctx, head, local_types, closures, visiting);
            }
          }
          if matches!(proc, CalcitProc::NativeEnumAssoc)
            && items.len() == 4
            && let Some(receiver_ev) = infer_wasm_evidence_in_scope(ctx, &items[1], local_types, closures, visiting)
          {
            let val_ev = infer_wasm_evidence_in_scope(ctx, &items[3], local_types, closures, visiting);
            let literal_index = match items.get(2) {
              Some(Calcit::Number(index)) if index.fract() == 0.0 && *index >= 0.0 && *index <= f64::from(u16::MAX) => {
                Some(*index as usize)
              }
              _ => None,
            };
            if receiver_ev.storage != OpenStorage::Boxed
              && let Some(index) = literal_index
              && let Some(def) = expand_wasm_value_type(&receiver_ev.annotation).resolve_to_enum()
            {
              let slot_compatible = if index == 0 {
                val_ev.as_ref().is_some_and(|ev| {
                  matches!(
                    expand_wasm_value_type(&ev.annotation).as_ref(),
                    CalcitTypeAnnotation::Tag | CalcitTypeAnnotation::Bool
                  )
                })
              } else {
                let slot_types: Vec<_> = def
                  .variants()
                  .iter()
                  .filter_map(|v| v.payload_types().get(index - 1))
                  .map(expand_wasm_value_type)
                  .collect();
                let val_ty = val_ev
                  .as_ref()
                  .map(|ev| expand_wasm_value_type(&ev.annotation))
                  .unwrap_or_else(|| DYNAMIC_TYPE.clone());
                !slot_types.is_empty()
                  && slot_types.iter().all(|slot_ty| {
                    slot_ty == &val_ty
                      || (matches!(slot_ty.as_ref(), CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_))
                        && matches!(val_ty.as_ref(), CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)))
                  })
              };
              if slot_compatible {
                return Some(WasmTypeEvidence::contract(receiver_ev.annotation.clone()));
              }
            }
            return Some(WasmTypeEvidence {
              storage: OpenStorage::Boxed,
              ..WasmTypeEvidence::contract(
                infer_static_type_from_expr(expr).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::AnonymousEnum)),
              )
            });
          }
          if matches!(proc, CalcitProc::NativeEnumNth)
            && let Some(receiver_ev) = infer_wasm_evidence_in_scope(ctx, items.get(1)?, local_types, closures, visiting)
          {
            if let Some(Calcit::Number(index)) = items.get(2)
              && index.fract() == 0.0
              && *index >= 1.0
              && *index <= f64::from(u16::MAX)
            {
              if let Some(slot) = receiver_ev
                .enum_slots
                .as_ref()
                .and_then(EnumConstructorShape::fixed_slots)
                .and_then(|slots| slots.get(*index as usize))
              {
                if slot.boxed_by_constructor || slot.aggregate_storage == OpenStorage::Boxed {
                  return Some(WasmTypeEvidence {
                    storage: OpenStorage::Boxed,
                    ..WasmTypeEvidence::contract(slot.ty.clone())
                  });
                }
                return Some(WasmTypeEvidence::contract(slot.ty.clone()));
              }
              if let Some(def) = expand_wasm_value_type(&receiver_ev.annotation).resolve_to_enum() {
                // Variants without this slot trap at the projection. For the rest,
                // open fields and concrete heap fields share a pointer representation,
                // while uniform scalar fields retain their proven scalar type.
                let slot_types: Vec<_> = def
                  .variants()
                  .iter()
                  .filter_map(|v| v.payload_types().get(*index as usize - 1))
                  .collect();
                if !slot_types.is_empty() {
                  let expanded_slots: Vec<_> = slot_types.iter().map(|ty| expand_wasm_value_type(ty)).collect();
                  let uniform_slot = if expanded_slots.windows(2).all(|w| w[0] == w[1]) {
                    Some(expanded_slots[0].clone())
                  } else if expanded_slots
                    .iter()
                    .all(|ty| matches!(ty.as_ref(), CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)))
                  {
                    Some(Arc::new(CalcitTypeAnnotation::Number))
                  } else {
                    None
                  };
                  if let Some(slot_ty) = uniform_slot {
                    return Some(WasmTypeEvidence {
                      storage: if matches!(slot_ty.as_ref(), CalcitTypeAnnotation::Dynamic) || nil_type_evidence_is_open(&slot_ty) {
                        OpenStorage::Boxed
                      } else {
                        OpenStorage::Unspecified
                      },
                      ..WasmTypeEvidence::contract(slot_ty)
                    });
                  }
                  if expanded_slots.iter().all(|ty| {
                    matches!(ty.as_ref(), CalcitTypeAnnotation::Dynamic)
                      || ContainerSlotKind::from_type_annotation(ty) == ContainerSlotKind::ExactHeapPtr
                  }) {
                    return Some(WasmTypeEvidence {
                      storage: OpenStorage::Boxed,
                      ..WasmTypeEvidence::contract(infer_static_type_from_expr(expr).unwrap_or_else(|| DYNAMIC_TYPE.clone()))
                    });
                  }
                }
              }
            }
            if receiver_ev.storage == OpenStorage::Boxed {
              return Some(WasmTypeEvidence {
                storage: OpenStorage::Boxed,
                ..WasmTypeEvidence::contract(DYNAMIC_TYPE.clone())
              });
            }
          }
          if matches!(proc, CalcitProc::NativeListNth)
            && items.len() == 3
            && let Some(list_ev) = infer_wasm_evidence_in_scope(ctx, &items[1], local_types, closures, visiting)
          {
            // A literal index selects one constructor even when the other slots hold
            // different variants. Only use direct list construction (no spreads).
            if let Calcit::Number(index) = &items[2]
              && index.fract() == 0.0
              && *index >= 0.0
              && let Calcit::List(literal) = &items[1]
              && matches!(literal.first(), Some(Calcit::Proc(CalcitProc::List)))
              && let Some(position) = (*index as usize).checked_add(1)
              && let Some(value) = literal.get(position)
              && let Some(selected) = infer_wasm_evidence_in_scope(ctx, value, local_types, closures, visiting)
              && selected.enum_slots.is_some()
              && selected.has_nominal_enum_type()
            {
              return Some(selected);
            }
            if let Some(element) = list_ev.known_list_element() {
              return Some(element);
            }
            let elem_codec_hint = list_ev.codec_hint.as_ref().and_then(|hint| {
              let exp_hint = expand_wasm_value_type(hint);
              match exp_hint.as_ref() {
                CalcitTypeAnnotation::List(inner) => Some(inner.clone()),
                CalcitTypeAnnotation::Tuple(slots) => {
                  if let Calcit::Number(idx) = &items[2]
                    && idx.fract() == 0.0
                    && *idx >= 0.0
                  {
                    slots.get(*idx as usize).cloned()
                  } else {
                    slots.first().filter(|first| slots.iter().all(|s| s == *first)).cloned()
                  }
                }
                _ => None,
              }
            });
            let expanded = CalcitTypeAnnotation::expand_schema_alias(&list_ev.annotation);
            match expanded.as_ref() {
              CalcitTypeAnnotation::Tuple(slots) => {
                if !matches!(&items[2], Calcit::Number(_))
                  && slots.windows(2).any(|pair| pair[0] != pair[1])
                  && slots.iter().all(|slot| proven_disjoint_value_kind(slot).is_some())
                {
                  return Some(WasmTypeEvidence {
                    storage: OpenStorage::Boxed,
                    ..WasmTypeEvidence::contract(DYNAMIC_TYPE.clone())
                  });
                }
                if let Calcit::Number(idx) = &items[2]
                  && idx.fract() == 0.0
                  && *idx >= 0.0
                  && let Some(slot_ty) = slots.get(*idx as usize)
                {
                  return Some(WasmTypeEvidence {
                    storage: list_ev.storage.item(&items[2]),
                    literal_fields: match &list_ev.element_constructor {
                      Some(ListConstructors::Row(fields)) if *idx == 1.0 || *idx == 2.0 => fields[*idx as usize - 1].fields.clone(),
                      _ => None,
                    },
                    annotation: slot_ty.clone(),
                    element_constructor: match &list_ev.element_constructor {
                      Some(ListConstructors::AtIndex(index, inner)) if *idx == *index as f64 => Some(*inner.clone()),
                      _ => None,
                    },
                    codec_hint: elem_codec_hint,
                    ..WasmTypeEvidence::contract(DYNAMIC_TYPE.clone())
                  });
                }
              }
              CalcitTypeAnnotation::List(elem_ty) => {
                return Some(WasmTypeEvidence {
                  storage: list_ev.storage.item(&items[2]),
                  annotation: elem_ty.clone(),
                  codec_hint: elem_codec_hint,
                  set_member_types: list_ev.set_member_types,
                  ..WasmTypeEvidence::contract(DYNAMIC_TYPE.clone())
                });
              }
              _ => {}
            }
          }
          if matches!(proc, CalcitProc::Set) {
            let member_types = items
              .iter()
              .skip(1)
              .map(|item| {
                infer_wasm_evidence_in_scope(ctx, item, local_types, closures, visiting)
                  .map(|ev| CalcitTypeAnnotation::expand_schema_alias(&ev.annotation))
                  .unwrap_or_else(|| DYNAMIC_TYPE.clone())
              })
              .collect::<Vec<_>>();
            let annotation = if items.len() == 1 {
              Arc::new(CalcitTypeAnnotation::Set(calcit_core::calcit::type_annotation::NEVER_TYPE.clone()))
            } else {
              infer_static_type_from_expr(expr).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Set(DYNAMIC_TYPE.clone())))
            };
            return Some(WasmTypeEvidence {
              annotation,
              set_member_types: Some(member_types),
              ..WasmTypeEvidence::contract(DYNAMIC_TYPE.clone())
            });
          }
          if matches!(proc, CalcitProc::JsonParse) {
            return Some(WasmTypeEvidence::contract(DYNAMIC_TYPE.clone()));
          }
          if matches!(proc, CalcitProc::NativeStructNth)
            && items.len() >= 3
            && let Calcit::Number(idx) = &items[2]
            && idx.fract() == 0.0
            && *idx >= 0.0
            && let Some(struct_ev) = infer_wasm_evidence_in_scope(ctx, &items[1], local_types, closures, visiting)
            && let Some(fields) = resolved_struct_fields_for_annotation(&struct_ev.annotation)
            && let Some((_, field_ty)) = fields.get(*idx as usize)
          {
            return Some(WasmTypeEvidence::contract(field_ty.clone()));
          }
          if matches!(proc, CalcitProc::NativeStructToMap)
            && items.len() == 2
            && let Some(struct_ev) = infer_wasm_evidence_in_scope(ctx, &items[1], local_types, closures, visiting)
          {
            let resolved_fields = resolved_struct_fields_for_annotation(&struct_ev.annotation);
            let storage = if struct_ev.storage == OpenStorage::Boxed || resolved_fields.as_deref().is_some_and(needs_boxed_struct_map) {
              OpenStorage::MapValues(Box::new(OpenStorage::Boxed))
            } else {
              OpenStorage::Unspecified
            };
            let val_ty = if let Some(fields) = resolved_fields {
              if fields.is_empty() {
                calcit_core::calcit::type_annotation::NEVER_TYPE.clone()
              } else {
                let first_ty = CalcitTypeAnnotation::expand_schema_alias(&fields[0].1);
                if fields[1..]
                  .iter()
                  .all(|(_, ty)| CalcitTypeAnnotation::expand_schema_alias(ty) == first_ty)
                {
                  first_ty
                } else {
                  DYNAMIC_TYPE.clone()
                }
              }
            } else {
              DYNAMIC_TYPE.clone()
            };
            let tag_ty = Arc::new(CalcitTypeAnnotation::Tag);
            return Some(WasmTypeEvidence {
              storage,
              annotation: Arc::new(CalcitTypeAnnotation::Map(tag_ty.clone(), val_ty)),
              set_member_types: Some(vec![tag_ty]),
              ..WasmTypeEvidence::contract(DYNAMIC_TYPE.clone())
            });
          }
          if matches!(proc, CalcitProc::NativeMap) && (items.len() - 1).is_multiple_of(2) {
            let key_types = items
              .iter()
              .skip(1)
              .step_by(2)
              .map(|k| {
                infer_wasm_evidence_in_scope(ctx, k, local_types, closures, visiting)
                  .map(|ev| CalcitTypeAnnotation::expand_schema_alias(&ev.annotation))
                  .unwrap_or_else(|| DYNAMIC_TYPE.clone())
              })
              .collect::<Vec<_>>();
            let kv_pairs: Vec<(Calcit, Calcit)> = items
              .iter()
              .skip(1)
              .step_by(2)
              .cloned()
              .zip(items.iter().skip(2).step_by(2).cloned())
              .collect();
            let values = map_value_evidence(ctx, &kv_pairs, local_types, closures, visiting);
            let never = calcit_core::calcit::type_annotation::NEVER_TYPE.clone();
            let annotation = if items.len() == 1 {
              Arc::new(CalcitTypeAnnotation::Map(never.clone(), never))
            } else {
              let inferred_k = key_types.iter().fold(never.clone(), |acc, k| join_collection_slot_type(&acc, k));
              let inferred_v = values.iter().fold(never, |acc, value| {
                join_collection_slot_type(&acc, &expand_wasm_value_type(&value.annotation))
              });
              let refine_slot = |static_slot: &Arc<CalcitTypeAnnotation>, inferred: &Arc<CalcitTypeAnnotation>| {
                if (nil_type_evidence_is_open(&expand_wasm_value_type(static_slot)) || static_slot.contains_type_var())
                  && !inferred.contains_type_var()
                  && !nil_type_evidence_is_open(&expand_wasm_value_type(inferred))
                {
                  inferred.clone()
                } else {
                  static_slot.clone()
                }
              };
              match infer_static_type_from_expr(expr) {
                Some(static_ty) => match CalcitTypeAnnotation::expand_schema_alias(&static_ty).as_ref() {
                  CalcitTypeAnnotation::Map(sk, sv) => Arc::new(CalcitTypeAnnotation::Map(
                    refine_slot(sk, &inferred_k),
                    refine_slot(sv, &inferred_v),
                  )),
                  _ => static_ty,
                },
                None => Arc::new(CalcitTypeAnnotation::Map(inferred_k, inferred_v)),
              }
            };
            let codec_hint = literal_tag_map_codec_hint(&kv_pairs, &values, &annotation);
            return Some(WasmTypeEvidence {
              literal_fields: literal_fields(&kv_pairs, &values),
              storage: {
                match OpenStorage::map_value_storage(
                  &values,
                  kv_pairs.iter().all(|(_, v)| OpenStorage::literal_scalar(v)),
                  kv_pairs.iter().all(|(key, _)| matches!(key, Calcit::Tag(_))),
                ) {
                  Some(OpenStorage::Unspecified) | None => OpenStorage::Unspecified,
                  Some(item) => OpenStorage::MapValues(Box::new(item)),
                }
              },
              annotation,
              codec_hint,
              set_member_types: Some(key_types),
              ..WasmTypeEvidence::contract(DYNAMIC_TYPE.clone())
            });
          }
          if matches!(
            proc,
            CalcitProc::NativeInclude | CalcitProc::NativeExclude | CalcitProc::NativeMapAssoc | CalcitProc::NativeMapDissoc
          ) && items.len() >= 3
            && let Some(base_ev) = infer_wasm_evidence_in_scope(ctx, &items[1], local_types, closures, visiting)
          {
            let is_map_op = matches!(proc, CalcitProc::NativeMapAssoc | CalcitProc::NativeMapDissoc);
            let base_is_empty = base_ev.set_member_types.as_deref() == Some(&[]);
            let mut combined = Vec::new();
            if let Some(base_members) = base_ev.set_member_types {
              for ty in &base_members {
                push_unique_member_type(&mut combined, ty);
              }
            } else {
              let expanded_base = CalcitTypeAnnotation::expand_schema_alias(&base_ev.annotation);
              match expanded_base.as_ref() {
                CalcitTypeAnnotation::Set(k) | CalcitTypeAnnotation::Map(k, _) => push_unique_member_type(&mut combined, k),
                _ => push_unique_member_type(&mut combined, &DYNAMIC_TYPE),
              }
            }
            let expanded_base_ann = CalcitTypeAnnotation::expand_schema_alias(&base_ev.annotation);
            let base_matches_kind = if is_map_op {
              matches!(expanded_base_ann.as_ref(), CalcitTypeAnnotation::Map(_, _))
            } else {
              matches!(expanded_base_ann.as_ref(), CalcitTypeAnnotation::Set(_))
            };
            let annotation = if matches!(proc, CalcitProc::NativeInclude) {
              let mut elem_ann = match expanded_base_ann.as_ref() {
                CalcitTypeAnnotation::Set(base_e) => Some(effective_collection_slot(base_e, base_is_empty)),
                _ => None,
              };
              for arg in items.iter().skip(2) {
                let elem_ty = infer_wasm_evidence_in_scope(ctx, arg, local_types, closures, visiting)
                  .map(|e| e.annotation)
                  .unwrap_or_else(|| DYNAMIC_TYPE.clone());
                push_unique_member_type(&mut combined, &elem_ty);
                if let Some(acc) = &mut elem_ann {
                  *acc = join_collection_slot_type(acc, &elem_ty);
                }
              }
              elem_ann.map(|e| Arc::new(CalcitTypeAnnotation::Set(e)))
            } else if matches!(proc, CalcitProc::NativeMapAssoc) {
              let mut map_ann = match expanded_base_ann.as_ref() {
                CalcitTypeAnnotation::Map(base_k, base_v) => Some((
                  effective_collection_slot(base_k, base_is_empty),
                  effective_collection_slot(base_v, base_is_empty),
                )),
                _ => None,
              };
              let mut rest = items.iter().skip(2);
              while let Some(key_expr) = rest.next() {
                let key_ty = infer_wasm_evidence_in_scope(ctx, key_expr, local_types, closures, visiting)
                  .map(|e| e.annotation)
                  .unwrap_or_else(|| DYNAMIC_TYPE.clone());
                push_unique_member_type(&mut combined, &key_ty);
                let val_ty = rest
                  .next()
                  .and_then(|val_expr| infer_wasm_evidence_in_scope(ctx, val_expr, local_types, closures, visiting))
                  .map(|e| e.annotation)
                  .unwrap_or_else(|| DYNAMIC_TYPE.clone());
                if let Some((k_acc, v_acc)) = &mut map_ann {
                  *k_acc = join_collection_slot_type(k_acc, &key_ty);
                  *v_acc = join_collection_slot_type(v_acc, &val_ty);
                }
              }
              map_ann.map(|(k, v)| Arc::new(CalcitTypeAnnotation::Map(k, v)))
            } else if base_matches_kind {
              Some(base_ev.annotation.clone())
            } else {
              None
            }
            .unwrap_or_else(|| {
              infer_static_type_from_expr(expr)
                .filter(|ty| !ty.contains_type_var())
                .unwrap_or_else(|| {
                  if is_map_op {
                    Arc::new(CalcitTypeAnnotation::Map(DYNAMIC_TYPE.clone(), DYNAMIC_TYPE.clone()))
                  } else {
                    Arc::new(CalcitTypeAnnotation::Set(DYNAMIC_TYPE.clone()))
                  }
                })
            });
            let storage = match proc {
              CalcitProc::NativeMapDissoc => base_ev.storage,
              CalcitProc::NativeMapAssoc if base_ev.storage == OpenStorage::Boxed || base_ev.storage.map_has_boxed_values() => {
                base_ev.storage
              }
              CalcitProc::NativeInclude | CalcitProc::NativeExclude
                if base_ev.storage == OpenStorage::Boxed
                  || matches!(&base_ev.storage, OpenStorage::ListOf(inner) if matches!(inner.as_ref(), OpenStorage::Boxed)) =>
              {
                base_ev.storage
              }
              _ => OpenStorage::Unspecified,
            };
            return Some(WasmTypeEvidence {
              annotation,
              storage,
              set_member_types: Some(combined),
              ..WasmTypeEvidence::contract(DYNAMIC_TYPE.clone())
            });
          }
          if matches!(
            proc,
            CalcitProc::NativeMerge | CalcitProc::NativeUnion | CalcitProc::NativeDifference | CalcitProc::NativeSetIntersection
          ) && items.len() > 1
          {
            let is_map_op = matches!(proc, CalcitProc::NativeMerge);
            let mut joined_map: Option<(Arc<CalcitTypeAnnotation>, Arc<CalcitTypeAnnotation>)> = None;
            let mut map_types_known = is_map_op;
            let mut boxed_values = false;
            let mut boxed_set = false;
            let mut combined = Vec::new();
            let mut all_known = true;
            for arg in items.iter().skip(1) {
              if let Some(arg_ev) = infer_wasm_evidence_in_scope(ctx, arg, local_types, closures, visiting) {
                boxed_values |= is_map_op && (arg_ev.storage == OpenStorage::Boxed || arg_ev.storage.map_has_boxed_values());
                boxed_set |= !is_map_op
                  && (arg_ev.storage == OpenStorage::Boxed
                    || matches!(&arg_ev.storage, OpenStorage::ListOf(inner) if matches!(inner.as_ref(), OpenStorage::Boxed)));
                if map_types_known && !join_merge_map_operand(&mut joined_map, &arg_ev) {
                  map_types_known = false;
                }
                if let Some(members) = arg_ev.set_member_types {
                  for ty in &members {
                    push_unique_member_type(&mut combined, ty);
                  }
                  continue;
                }
                let expanded_arg = CalcitTypeAnnotation::expand_schema_alias(&arg_ev.annotation);
                match expanded_arg.as_ref() {
                  CalcitTypeAnnotation::Map(k, _) | CalcitTypeAnnotation::Set(k) => {
                    push_unique_member_type(&mut combined, k);
                    continue;
                  }
                  _ => {}
                }
              }
              all_known = false;
              map_types_known = false;
              break;
            }
            if all_known {
              let annotation = if combined.is_empty() {
                let never = calcit_core::calcit::type_annotation::NEVER_TYPE.clone();
                if is_map_op {
                  Arc::new(CalcitTypeAnnotation::Map(never.clone(), never))
                } else {
                  Arc::new(CalcitTypeAnnotation::Set(never))
                }
              } else if map_types_known && let Some((k_ty, v_ty)) = joined_map {
                Arc::new(CalcitTypeAnnotation::Map(k_ty, v_ty))
              } else {
                infer_static_type_from_expr(expr).unwrap_or_else(|| {
                  if is_map_op {
                    Arc::new(CalcitTypeAnnotation::Map(DYNAMIC_TYPE.clone(), DYNAMIC_TYPE.clone()))
                  } else {
                    Arc::new(CalcitTypeAnnotation::Set(DYNAMIC_TYPE.clone()))
                  }
                })
              };
              return Some(WasmTypeEvidence {
                annotation,
                storage: if boxed_set {
                  OpenStorage::Boxed
                } else if boxed_values {
                  OpenStorage::MapValues(Box::new(OpenStorage::Boxed))
                } else {
                  OpenStorage::Unspecified
                },
                set_member_types: Some(combined),
                ..WasmTypeEvidence::contract(DYNAMIC_TYPE.clone())
              });
            }
          }
          if matches!(proc, CalcitProc::NativeListConcat)
            && let Some(ev) = infer_list_concat_evidence(ctx, &items.drop_left().to_vec(), local_types, closures, visiting)
          {
            return Some(ev);
          }
          if matches!(proc, CalcitProc::NativeNamedEnumNew) {
            let definition = items.get(1).and_then(|item| resolve_enum_ref(item).ok());
            let variant = match items.get(2) {
              Some(Calcit::Tag(tag)) => definition.as_ref().and_then(|def| def.find_variant(tag)),
              _ => None,
            };
            let declared_dynamic = |index: usize| {
              variant
                .and_then(|variant| variant.payload_types().get(index))
                .is_some_and(|ty| matches!(ty.as_ref(), CalcitTypeAnnotation::Dynamic))
            };
            let declared_open_contract = |index: usize| {
              variant
                .and_then(|variant| variant.payload_types().get(index))
                .is_some_and(contains_open_dynamic)
            };
            let fields: Vec<_> = items
              .iter()
              .skip(2)
              .map(|arg| infer_wasm_evidence_in_scope(ctx, arg, local_types, closures, visiting))
              .collect();
            return infer_static_type_from_expr(expr)
              .filter(|inferred| inferred.is_proven_for(&CalcitTypeAnnotation::AnonymousEnum))
              .map(|annotation| WasmTypeEvidence {
                storage: match items.get(2) {
                  Some(Calcit::Tag(tag)) => OpenStorage::variant(
                    tag.ref_str(),
                    fields
                      .iter()
                      .skip(1)
                      .enumerate()
                      .map(|(index, ev)| {
                        // The nominal field contract already determines open storage for every constructor.
                        if declared_open_contract(index) {
                          OpenStorage::Unspecified
                        } else {
                          ev.as_ref().map(|v| v.storage.clone()).unwrap_or_default()
                        }
                      })
                      .collect(),
                  ),
                  _ => OpenStorage::Unspecified,
                },
                enum_slots: fields
                  .iter()
                  .enumerate()
                  .map(|(i, ev)| {
                    Some(EnumSlotEvidence {
                      aggregate_storage: match &ev.as_ref()?.storage {
                        s @ (OpenStorage::MapValues(_) | OpenStorage::List(_) | OpenStorage::ListOf(_) | OpenStorage::Variant(..)) => {
                          s.clone()
                        }
                        _ => OpenStorage::Unspecified,
                      },
                      ty: ev.as_ref()?.annotation.clone(),
                      boxed_by_constructor: i.checked_sub(1).is_some_and(declared_dynamic),
                    })
                  })
                  .collect::<Option<Vec<_>>>()
                  .map(|slots| EnumConstructorShape::Fixed {
                    slots,
                    tag: items.get(2).and_then(|head| match head {
                      Calcit::Tag(tag) => Some(Arc::from(tag.ref_str())),
                      _ => None,
                    }),
                  }),
                exact_impls: annotation.resolve_to_enum().is_some(),
                ..WasmTypeEvidence::contract(annotation)
              })
              .or_else(|| Some(WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::AnonymousEnum))));
          }
          if matches!(proc, CalcitProc::NativeMapGet)
            && let Some(map) = infer_wasm_evidence_in_scope(ctx, items.get(1)?, local_types, closures, visiting)
            && let Some(annotation) = infer_static_type_from_expr(expr)
          {
            if let OpenStorage::MapValues(item) = map.storage {
              return Some(WasmTypeEvidence {
                storage: OpenStorage::variant("some", vec![*item]),
                ..WasmTypeEvidence::contract(annotation)
              });
            }
            if map.storage == OpenStorage::Boxed {
              return Some(WasmTypeEvidence {
                storage: OpenStorage::variant("some", vec![OpenStorage::Boxed]),
                ..WasmTypeEvidence::contract(annotation)
              });
            }
          }
          if matches!(proc, CalcitProc::NativeEnumDefinition) {
            let annotation = infer_static_type_from_expr(expr)
              .filter(|ty| !nil_type_evidence_is_open(&expand_wasm_value_type(ty)))
              .unwrap_or_else(|| {
                Arc::new(CalcitTypeAnnotation::TypeRef(
                  Arc::from("calcit.core/Option"),
                  Arc::new(vec![Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("enum-def"))))]),
                ))
              });
            return Some(WasmTypeEvidence::contract(annotation));
          }
          let (ns, def) = proc.get_ns_def();
          let signature = program::lookup_def_schema(ns, def).resolve_to_fn().or_else(|| {
            proc
              .get_type_signature()
              .filter(|signature| signature.return_type.contains_type_var() || matches!(proc, CalcitProc::NativeEnumDefinition))
              .and_then(|signature| {
                CalcitTypeAnnotation::from_proc_parts(signature.arg_types.clone(), signature.return_type.clone(), proc.arity())
                  .resolve_to_fn()
              })
          })?;
          let base_storage = items
            .get(1)
            .and_then(|arg0| infer_wasm_evidence_in_scope(ctx, arg0, local_types, closures, visiting))
            .map(|ev| ev.storage)
            .unwrap_or_default();
          let strict_safe_list_header = matches!(proc, CalcitProc::NativeBufListToList);
          let result_storage = if matches!(proc, CalcitProc::NativeStructGet) && base_storage == OpenStorage::Boxed {
            OpenStorage::Boxed
          } else if matches!(
            proc,
            CalcitProc::NativeSetToList
              | CalcitProc::NativeMapToList
              | CalcitProc::NativeStructGet
              | CalcitProc::NativeListSlice
              | CalcitProc::NativeListRest
              | CalcitProc::Append
              | CalcitProc::Prepend
              | CalcitProc::NativeListAppend
              | CalcitProc::NativeListPrepend
              | CalcitProc::NativeListAssoc
              | CalcitProc::NativeListDissoc
              | CalcitProc::NativeEnumAssoc
              | CalcitProc::NativeListNth
              | CalcitProc::NativeEnumNth
          ) && (base_storage == OpenStorage::Boxed
            || base_storage.map_has_boxed_values()
            || matches!(&base_storage, OpenStorage::ListOf(inner) if matches!(inner.as_ref(), OpenStorage::Boxed)))
          {
            if matches!(
              proc,
              CalcitProc::Append
                | CalcitProc::Prepend
                | CalcitProc::NativeListAppend
                | CalcitProc::NativeListPrepend
                | CalcitProc::NativeListAssoc
            ) && let Some(val_arg) = items.iter().last()
              && !expr_and_evidence_boxable_as_boxed_in_scope(ctx, val_arg, local_types, closures, visiting)
            {
              OpenStorage::Unspecified
            } else {
              OpenStorage::Boxed
            }
          } else if matches!(proc, CalcitProc::NativeListFirst | CalcitProc::NativeListLast)
            && (base_storage == OpenStorage::Boxed
              || matches!(&base_storage, OpenStorage::ListOf(inner) if matches!(inner.as_ref(), OpenStorage::Boxed)))
          {
            OpenStorage::variant("some", vec![OpenStorage::Boxed])
          } else if matches!(proc, CalcitProc::Ref | CalcitProc::AtomDeref)
            && (base_storage == OpenStorage::Boxed
              || base_storage.map_has_boxed_values()
              || matches!(&base_storage, OpenStorage::ListOf(inner) if matches!(inner.as_ref(), OpenStorage::Boxed)))
          {
            base_storage
          } else if matches!(
            proc,
            CalcitProc::Foldl | CalcitProc::NativeListFoldl | CalcitProc::NativeListFoldlShortcut | CalcitProc::FoldrShortcut
          ) {
            let init_storage = items
              .get(2)
              .and_then(|init| infer_wasm_evidence_in_scope(ctx, init, local_types, closures, visiting))
              .map(|ev| ev.storage)
              .unwrap_or_default();
            if init_storage.has_boxed_slots() {
              init_storage
            } else {
              OpenStorage::Unspecified
            }
          } else {
            OpenStorage::Unspecified
          };
          if !signature.return_type.contains_type_var() {
            // Retain inferred constructor identity and payload evidence only
            // when it proves the existing fixed result contract.
            return infer_static_type_from_expr(expr)
              .filter(|inferred| inferred.is_proven_for(signature.return_type.as_ref()))
              .map(|annotation| WasmTypeEvidence {
                storage: result_storage.clone(),
                strict_safe_list_header,
                exact_impls: matches!(proc, CalcitProc::NativeEnumNew | CalcitProc::NativeNamedEnumNew)
                  && annotation.resolve_to_enum().is_some(),
                ..WasmTypeEvidence::contract(annotation)
              })
              .or_else(|| {
                Some(WasmTypeEvidence {
                  storage: result_storage.clone(),
                  strict_safe_list_header,
                  ..WasmTypeEvidence::contract(signature.return_type.clone())
                })
              });
          }
          let mut bindings = TypeBindings::new();
          for (index, argument) in items.iter().skip(1).enumerate() {
            let expected = signature.arg_types.get(index).or(signature.rest_type.as_ref())?;
            let actual = infer_wasm_evidence_in_scope(ctx, argument, local_types, closures, visiting)?;
            if !prove_wasm_arg_bindings(&actual.annotation, expected, &mut bindings) {
              return None;
            }
          }
          let result = replace_unbound_type_vars_with_never(&signature.return_type.substitute_type_vars(&bindings));
          (!result.contains_type_var()).then(|| WasmTypeEvidence {
            storage: result_storage,
            strict_safe_list_header,
            ..WasmTypeEvidence::contract(result)
          })
        }
        _ => None,
      })
      .or_else(|| infer_static_type_from_expr(expr).map(WasmTypeEvidence::contract)),
    Calcit::Proc(CalcitProc::NativeMap) => {
      let never = calcit_core::calcit::type_annotation::NEVER_TYPE.clone();
      Some(WasmTypeEvidence {
        literal_fields: Some(Arc::new(BTreeMap::new())),
        set_member_types: Some(vec![]),
        ..WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Map(never.clone(), never)))
      })
    }
    Calcit::Proc(CalcitProc::Set) => {
      let never = calcit_core::calcit::type_annotation::NEVER_TYPE.clone();
      Some(WasmTypeEvidence {
        set_member_types: Some(vec![]),
        ..WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Set(never)))
      })
    }
    Calcit::Enum(_) | Calcit::Struct(_) => infer_static_type_from_expr(expr).map(|annotation| WasmTypeEvidence {
      exact_impls: annotation.resolve_to_enum().is_some() || annotation.resolve_to_struct().is_some(),
      ..WasmTypeEvidence::contract(annotation)
    }),
    _ => {
      let known_function = resolve_known_function_value(ctx, expr);
      infer_static_type_from_expr(expr)
        .or_else(|| known_function.is_some().then(|| DYNAMIC_TYPE.clone()))
        .map(|annotation| WasmTypeEvidence {
          known_function,
          ..WasmTypeEvidence::contract(annotation)
        })
    }
  };
  if let Some(ref mut evidence) = result
    && evidence.codec_hint.is_none()
  {
    evidence.codec_hint = infer_enum_constructor_codec_hint(ctx, expr, &evidence.annotation, local_types, closures, visiting);
  }
  result
}

pub(super) fn infer_enum_constructor_codec_hint(
  ctx: &WasmGenCtx,
  expr: &Calcit,
  base_annotation: &Arc<CalcitTypeAnnotation>,
  local_types: &HashMap<String, WasmTypeEvidence>,
  closures: &HashMap<String, Arc<InlineClosure>>,
  visiting: &mut HashSet<String>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  match expr {
    Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == "calcit.core" && def.as_ref() == "None" => {
      let enum_def = base_annotation.resolve_to_enum()?;
      Some(Arc::new(CalcitTypeAnnotation::Enum(
        Arc::new(enum_def),
        Arc::new(vec![calcit_core::calcit::type_annotation::NEVER_TYPE.clone()]),
      )))
    }
    Calcit::List(items) if matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeNamedEnumNew))) => {
      let Calcit::Tag(variant_tag) = items.get(2)? else {
        return None;
      };
      let enum_def = base_annotation.resolve_to_enum()?;
      if enum_def.generics().is_empty() {
        return None;
      }
      let variant = enum_def.find_variant(variant_tag)?;
      let mut payload_hints = Vec::new();
      let mut any_custom_codec_hint = false;
      for payload_expr in items.iter().skip(3) {
        let evidence = infer_wasm_evidence_in_scope(ctx, payload_expr, local_types, closures, visiting)?;
        if evidence.codec_hint.is_some() {
          any_custom_codec_hint = true;
        }
        payload_hints.push(evidence.codec_hint.unwrap_or(evidence.annotation));
      }
      if !any_custom_codec_hint {
        return None;
      }
      let base_args: &[Arc<CalcitTypeAnnotation>] = match base_annotation.as_ref() {
        CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => args.as_slice(),
        _ => &[],
      };
      let mut bindings = TypeBindings::new();
      for (actual_ty, expected_ty) in payload_hints.into_iter().zip(variant.payload_types().iter()) {
        match expected_ty.as_ref() {
          CalcitTypeAnnotation::TypeVar(name) if enum_def.generics().contains(name) => {
            bindings.insert(name.clone(), actual_ty);
          }
          CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() && enum_def.generics().contains(name) => {
            bindings.insert(name.clone(), actual_ty);
          }
          _ => {
            let _ = actual_ty.prove_available_bindings(expected_ty, &mut bindings);
          }
        }
      }
      let args = enum_def
        .generics()
        .iter()
        .enumerate()
        .map(|(idx, g)| {
          bindings
            .get(g)
            .cloned()
            .or_else(|| base_args.get(idx).cloned())
            .unwrap_or_else(|| calcit_core::calcit::type_annotation::NEVER_TYPE.clone())
        })
        .collect();
      Some(Arc::new(CalcitTypeAnnotation::Enum(Arc::new(enum_def), Arc::new(args))))
    }
    _ => None,
  }
}

pub(super) fn infer_encoded_struct_field_type_with_seen(
  def: &CalcitStructDef,
  args: &[Arc<CalcitTypeAnnotation>],
  idx: usize,
  visiting: &mut HashSet<String>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let raw_field = def.field_types.get(idx)?;
  let substituted = if def.generics.is_empty() || args.is_empty() {
    CalcitTypeAnnotation::expand_schema_alias(raw_field)
  } else {
    let bindings: TypeBindings = def
      .generics
      .iter()
      .zip(args.iter())
      .map(|(name, arg)| (name.clone(), CalcitTypeAnnotation::expand_schema_alias(arg)))
      .collect();
    CalcitTypeAnnotation::expand_schema_alias(&raw_field.substitute_type_vars(&bindings))
  };
  if let Some(enum_def) = substituted.resolve_to_enum()
    && enum_def.name().ref_str() == "Option"
    && let CalcitTypeAnnotation::Enum(_, opt_args) | CalcitTypeAnnotation::TypeRef(_, opt_args) = substituted.as_ref()
    && opt_args.len() == 1
  {
    let inner = CalcitTypeAnnotation::expand_schema_alias(&opt_args[0]);
    let inner_is_option = inner
      .resolve_to_enum()
      .is_some_and(|inner_enum| inner_enum.name().ref_str() == "Option");
    if inner_is_option {
      return Some(Arc::new(CalcitTypeAnnotation::Enum(
        Arc::new(enum_def),
        Arc::new(vec![infer_encoded_map_type_with_seen(&inner, visiting)]),
      )));
    }
    return Some(infer_encoded_map_type_with_seen(&inner, visiting));
  }
  Some(infer_encoded_map_type_with_seen(&substituted, visiting))
}

pub(super) fn infer_encoded_struct_map_value_type_with_seen(
  def: &CalcitStructDef,
  args: &[Arc<CalcitTypeAnnotation>],
  visiting: &mut HashSet<String>,
) -> Arc<CalcitTypeAnnotation> {
  if def.field_types.is_empty() {
    return DYNAMIC_TYPE.clone();
  }
  let struct_key = def.definition_ref.as_deref().unwrap_or_else(|| def.name.ref_str()).to_owned();
  if !visiting.insert(struct_key.clone()) {
    return DYNAMIC_TYPE.clone();
  }
  let mut common: Option<Arc<CalcitTypeAnnotation>> = None;
  let mut matched = true;
  for idx in 0..def.field_types.len() {
    let Some(field_ty) = infer_encoded_struct_field_type_with_seen(def, args, idx, visiting) else {
      matched = false;
      break;
    };
    match &common {
      None => common = Some(field_ty),
      Some(prev) if prev == &field_ty => {}
      Some(_) => {
        matched = false;
        break;
      }
    }
  }
  visiting.remove(&struct_key);
  if matched {
    common.unwrap_or_else(|| DYNAMIC_TYPE.clone())
  } else {
    DYNAMIC_TYPE.clone()
  }
}

pub(super) fn infer_encoded_struct_map_value_type(
  def: &CalcitStructDef,
  args: &[Arc<CalcitTypeAnnotation>],
) -> Arc<CalcitTypeAnnotation> {
  infer_encoded_struct_map_value_type_with_seen(def, args, &mut HashSet::new())
}

pub(super) fn infer_encoded_map_type_with_seen(
  annotation: &Arc<CalcitTypeAnnotation>,
  visiting: &mut HashSet<String>,
) -> Arc<CalcitTypeAnnotation> {
  let expanded = expand_wasm_value_type(annotation);
  match expanded.as_ref() {
    CalcitTypeAnnotation::List(inner) => Arc::new(CalcitTypeAnnotation::List(infer_encoded_map_type_with_seen(inner, visiting))),
    CalcitTypeAnnotation::Set(inner) => Arc::new(CalcitTypeAnnotation::Set(infer_encoded_map_type_with_seen(inner, visiting))),
    CalcitTypeAnnotation::Map(k, v) => Arc::new(CalcitTypeAnnotation::Map(
      infer_encoded_map_type_with_seen(k, visiting),
      infer_encoded_map_type_with_seen(v, visiting),
    )),
    CalcitTypeAnnotation::Tuple(slots) => Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(
      slots.iter().map(|s| infer_encoded_map_type_with_seen(s, visiting)).collect(),
    ))),
    CalcitTypeAnnotation::Struct(def, args) => Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::Tag),
      infer_encoded_struct_map_value_type_with_seen(def, args, visiting),
    )),
    CalcitTypeAnnotation::StructValue(def) => Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::Tag),
      infer_encoded_struct_map_value_type_with_seen(def, &[], visiting),
    )),
    CalcitTypeAnnotation::Enum(def, args) => {
      if def.name().ref_str() == "Option" {
        DYNAMIC_TYPE.clone()
      } else {
        Arc::new(CalcitTypeAnnotation::Enum(
          def.clone(),
          Arc::new(args.iter().map(|a| infer_encoded_map_type_with_seen(a, visiting)).collect()),
        ))
      }
    }
    CalcitTypeAnnotation::TypeRef(_, args) => {
      if let Some(def) = expanded.resolve_to_struct() {
        Arc::new(CalcitTypeAnnotation::Map(
          Arc::new(CalcitTypeAnnotation::Tag),
          infer_encoded_struct_map_value_type_with_seen(&def, args, visiting),
        ))
      } else if let Some(def) = expanded.resolve_to_enum() {
        if def.name().ref_str() == "Option" {
          DYNAMIC_TYPE.clone()
        } else {
          Arc::new(CalcitTypeAnnotation::Enum(
            Arc::new(def),
            Arc::new(args.iter().map(|a| infer_encoded_map_type_with_seen(a, visiting)).collect()),
          ))
        }
      } else {
        DYNAMIC_TYPE.clone()
      }
    }
    CalcitTypeAnnotation::Nil
    | CalcitTypeAnnotation::Unit
    | CalcitTypeAnnotation::Bool
    | CalcitTypeAnnotation::Number
    | CalcitTypeAnnotation::Numeric(_)
    | CalcitTypeAnnotation::String
    | CalcitTypeAnnotation::Tag
    | CalcitTypeAnnotation::Symbol
    | CalcitTypeAnnotation::Buffer
    | CalcitTypeAnnotation::CirruQuote => expanded,
    _ => DYNAMIC_TYPE.clone(),
  }
}

pub(super) fn infer_encoded_map_type(annotation: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  infer_encoded_map_type_with_seen(annotation, &mut HashSet::new())
}

pub(super) fn infer_encoded_codec_hint(annotation: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  let expanded = expand_wasm_value_type(annotation);
  match expanded.as_ref() {
    CalcitTypeAnnotation::List(inner) => Arc::new(CalcitTypeAnnotation::List(infer_encoded_codec_hint(inner))),
    CalcitTypeAnnotation::Set(inner) => Arc::new(CalcitTypeAnnotation::Set(infer_encoded_codec_hint(inner))),
    CalcitTypeAnnotation::Map(k, v) => Arc::new(CalcitTypeAnnotation::Map(infer_encoded_codec_hint(k), infer_encoded_codec_hint(v))),
    CalcitTypeAnnotation::Tuple(slots) => Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(
      slots.iter().map(infer_encoded_codec_hint).collect(),
    ))),
    CalcitTypeAnnotation::Struct(def, args) => Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::StructValue(def.clone())),
      Arc::new(CalcitTypeAnnotation::Struct(def.clone(), args.clone())),
    )),
    CalcitTypeAnnotation::StructValue(def) => Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::StructValue(def.clone())),
      Arc::new(CalcitTypeAnnotation::Struct(def.clone(), Arc::new(vec![]))),
    )),
    CalcitTypeAnnotation::Enum(def, args) => Arc::new(CalcitTypeAnnotation::Enum(
      def.clone(),
      Arc::new(args.iter().map(infer_encoded_codec_hint).collect()),
    )),
    CalcitTypeAnnotation::TypeRef(_, args) => {
      if let Some(def) = expanded.resolve_to_struct() {
        let def = Arc::new(def);
        Arc::new(CalcitTypeAnnotation::Map(
          Arc::new(CalcitTypeAnnotation::StructValue(def.clone())),
          Arc::new(CalcitTypeAnnotation::Struct(def, args.clone())),
        ))
      } else if let Some(def) = expanded.resolve_to_enum() {
        Arc::new(CalcitTypeAnnotation::Enum(
          Arc::new(def),
          Arc::new(args.iter().map(infer_encoded_codec_hint).collect()),
        ))
      } else {
        DYNAMIC_TYPE.clone()
      }
    }
    _ => infer_encoded_map_type(&expanded),
  }
}

/// A declared data result is not a witness for value-carried implementations.
/// Recover that witness from the checked body with the actual argument evidence.
pub(super) fn replace_unbound_type_vars_with_never(annotation: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  replace_unbound_type_vars_with_never_in_scope(annotation, &HashSet::new())
}

fn replace_fn_unbound_type_vars(
  sig: &calcit_core::calcit::CalcitFnTypeAnnotation,
  bound: &HashSet<Arc<str>>,
) -> Arc<calcit_core::calcit::CalcitFnTypeAnnotation> {
  let mut inner_bound = bound.clone();
  for g in sig.generics.iter() {
    inner_bound.insert(g.clone());
  }
  Arc::new(calcit_core::calcit::CalcitFnTypeAnnotation {
    arg_types: sig
      .arg_types
      .iter()
      .map(|a| replace_unbound_type_vars_with_never_in_scope(a, &inner_bound))
      .collect(),
    return_type: replace_unbound_type_vars_with_never_in_scope(&sig.return_type, &inner_bound),
    rest_type: sig
      .rest_type
      .as_ref()
      .map(|r| replace_unbound_type_vars_with_never_in_scope(r, &inner_bound)),
    guard: sig
      .guard
      .as_ref()
      .map(|g| replace_unbound_type_vars_with_never_in_scope(g, &inner_bound)),
    cases: Arc::new(
      sig
        .cases
        .iter()
        .map(|case| replace_fn_unbound_type_vars(case, &inner_bound))
        .collect(),
    ),
    ..sig.clone()
  })
}

fn replace_unbound_type_vars_with_never_in_scope(
  annotation: &Arc<CalcitTypeAnnotation>,
  bound: &HashSet<Arc<str>>,
) -> Arc<CalcitTypeAnnotation> {
  use CalcitTypeAnnotation as T;
  if !annotation.contains_type_var() {
    return annotation.clone();
  }
  match annotation.as_ref() {
    T::TypeVar(name) if !bound.contains(name) => calcit_core::calcit::type_annotation::NEVER_TYPE.clone(),
    T::TypeSlot(_) => calcit_core::calcit::type_annotation::NEVER_TYPE.clone(),
    T::List(inner) => Arc::new(T::List(replace_unbound_type_vars_with_never_in_scope(inner, bound))),
    T::Set(inner) => Arc::new(T::Set(replace_unbound_type_vars_with_never_in_scope(inner, bound))),
    T::Ref(inner, open_reason) => Arc::new(T::Ref(replace_unbound_type_vars_with_never_in_scope(inner, bound), *open_reason)),
    T::Nullable(inner, origin) => Arc::new(T::Nullable(replace_unbound_type_vars_with_never_in_scope(inner, bound), *origin)),
    T::Variadic(inner) => Arc::new(T::Variadic(replace_unbound_type_vars_with_never_in_scope(inner, bound))),
    T::Map(k, v) => Arc::new(T::Map(
      replace_unbound_type_vars_with_never_in_scope(k, bound),
      replace_unbound_type_vars_with_never_in_scope(v, bound),
    )),
    T::Tuple(slots) => Arc::new(T::Tuple(Arc::new(
      slots
        .iter()
        .map(|slot| replace_unbound_type_vars_with_never_in_scope(slot, bound))
        .collect(),
    ))),
    T::TypeRef(name, args) => Arc::new(T::TypeRef(
      name.clone(),
      Arc::new(
        args
          .iter()
          .map(|arg| replace_unbound_type_vars_with_never_in_scope(arg, bound))
          .collect(),
      ),
    )),
    T::Struct(def, args) => Arc::new(T::Struct(
      def.clone(),
      Arc::new(
        args
          .iter()
          .map(|arg| replace_unbound_type_vars_with_never_in_scope(arg, bound))
          .collect(),
      ),
    )),
    T::Enum(def, args) => Arc::new(T::Enum(
      def.clone(),
      Arc::new(
        args
          .iter()
          .map(|arg| replace_unbound_type_vars_with_never_in_scope(arg, bound))
          .collect(),
      ),
    )),
    T::Fn(sig) => Arc::new(T::Fn(replace_fn_unbound_type_vars(sig, bound))),
    _ => annotation.clone(),
  }
}

pub(super) fn join_optional_recur_evidence(init_ev: WasmTypeEvidence, r_ev: Option<WasmTypeEvidence>) -> WasmTypeEvidence {
  let Some(r_ev) = r_ev else {
    return WasmTypeEvidence::contract(DYNAMIC_TYPE.clone());
  };
  let init_is_option_none = init_ev.annotation.resolve_to_enum().is_some_and(|e| e.name().ref_str() == "Option")
    && matches!(
      init_ev.annotation.as_ref(),
      CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args)
        if args.first().is_some_and(|inner| matches!(inner.as_ref(), CalcitTypeAnnotation::Never))
    );
  if init_is_option_none && r_ev.annotation.resolve_to_enum().is_some_and(|e| e.name().ref_str() == "Option") {
    return WasmTypeEvidence {
      exact_impls: init_ev.exact_impls && r_ev.exact_impls,
      ..r_ev
    };
  }
  if init_ev.annotation == r_ev.annotation && init_ev.scalar_origin == r_ev.scalar_origin {
    let codec_hint = if init_ev.codec_hint == r_ev.codec_hint {
      init_ev.codec_hint
    } else {
      None
    };
    let known_function = if init_ev.known_function == r_ev.known_function {
      init_ev.known_function.clone()
    } else {
      None
    };
    let set_member_types = join_branch_member_types(init_ev.set_member_types, r_ev.set_member_types);
    let list_element_types = join_branch_member_types(init_ev.list_element_types, r_ev.list_element_types);
    return WasmTypeEvidence {
      codec_hint,
      known_function,
      set_member_types,
      list_element_types,
      exact_impls: init_ev.exact_impls && r_ev.exact_impls,
      element_constructor: init_ev.element_constructor.filter(|c| Some(c) == r_ev.element_constructor.as_ref()),
      literal_fields: init_ev.literal_fields.filter(|f| Some(f) == r_ev.literal_fields.as_ref()),
      enum_slots: init_ev.enum_slots.filter(|slots| Some(slots) == r_ev.enum_slots.as_ref()),
      ..init_ev
    };
  }
  let init_expanded = expand_wasm_value_type(&init_ev.annotation);
  let r_expanded = expand_wasm_value_type(&r_ev.annotation);
  if matches!(init_expanded.as_ref(), CalcitTypeAnnotation::Nil) {
    if matches!(r_expanded.as_ref(), CalcitTypeAnnotation::Nullable(_, NullableOrigin::Inferred)) {
      return WasmTypeEvidence::contract(r_ev.annotation);
    }
    if !nil_type_evidence_is_open(&r_expanded) && !matches!(r_expanded.as_ref(), CalcitTypeAnnotation::Never) {
      return WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Nullable(r_ev.annotation, NullableOrigin::Inferred)));
    }
  }
  WasmTypeEvidence::contract(DYNAMIC_TYPE.clone())
}

pub(super) fn find_first_recur_args(expr: &Calcit) -> Option<Vec<Calcit>> {
  let Calcit::List(xs) = expr else { return None };
  if matches!(xs.first(), Some(Calcit::Proc(CalcitProc::Recur))) {
    return Some(xs.drop_left().to_vec());
  }
  if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _) | Calcit::Fn { .. })) {
    return None;
  }
  xs.iter().find_map(find_first_recur_args)
}

fn destruct_list_branch_bindings(
  ctx: &WasmGenCtx,
  shape: &calcit_core::codegen::DestructListMatch<'_>,
  scope: &HashMap<String, WasmTypeEvidence>,
  closures: &HashMap<String, Arc<InlineClosure>>,
  visiting: &mut HashSet<String>,
) -> HashMap<String, WasmTypeEvidence> {
  let mut branch_scope = scope.clone();
  let subject_ev = infer_wasm_evidence_in_scope(ctx, shape.subject, scope, closures, visiting);
  if let Some(head_name) = shape.head {
    let elem_ev = subject_ev.as_ref().and_then(|ev| {
      if let Some(element) = ev.known_list_element() {
        return Some(element);
      }
      let expanded = CalcitTypeAnnotation::expand_schema_alias(&ev.annotation);
      match expanded.as_ref() {
        CalcitTypeAnnotation::List(elem) => Some(WasmTypeEvidence {
          storage: ev.storage.item(&Calcit::Number(0.0)),
          set_member_types: ev.set_member_types.clone(),
          ..WasmTypeEvidence::contract(elem.clone())
        }),
        _ => None,
      }
    });
    if let Some(ev) = elem_ev {
      branch_scope.insert(head_name.to_string(), ev);
    } else {
      branch_scope.remove(head_name.as_ref());
    }
  }
  if let Some(tail_name) = shape.tail {
    if let Some(ev) = subject_ev {
      let rest_ty = |ty: &Arc<CalcitTypeAnnotation>| -> Arc<CalcitTypeAnnotation> {
        match expand_wasm_value_type(ty).as_ref() {
          CalcitTypeAnnotation::Tuple(slots) => {
            if slots.len() > 1 {
              Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(slots[1..].to_vec())))
            } else {
              Arc::new(CalcitTypeAnnotation::List(calcit_core::calcit::type_annotation::NEVER_TYPE.clone()))
            }
          }
          _ => ty.clone(),
        }
      };
      let tail_ev = WasmTypeEvidence {
        storage: match &ev.storage {
          OpenStorage::List(items) => OpenStorage::List(items.get(1..).unwrap_or_default().into()),
          other => other.clone(),
        },
        element_constructor: match &ev.element_constructor {
          Some(ListConstructors::AtIndex(i, inner)) => i.checked_sub(1).map(|n| ListConstructors::AtIndex(n, inner.clone())),
          Some(ListConstructors::Row(_)) => None,
          fact => fact.clone(),
        },
        annotation: rest_ty(&ev.annotation),
        codec_hint: ev.codec_hint.as_ref().map(rest_ty),
        ..ev
      };
      branch_scope.insert(tail_name.to_string(), tail_ev);
    } else {
      branch_scope.remove(tail_name.as_ref());
    }
  }
  branch_scope
}

fn expr_syntactically_contains_recur(expr: &Calcit) -> bool {
  let Calcit::List(items) = expr else {
    return false;
  };
  match items.first() {
    Some(Calcit::Proc(CalcitProc::Recur)) => true,
    Some(Calcit::Syntax(CalcitSyntax::Defn, _) | Calcit::Fn { .. }) => false,
    _ => items.iter().any(expr_syntactically_contains_recur),
  }
}

fn any_reachable_recur<F>(
  ctx: &WasmGenCtx,
  expr: &Calcit,
  scope: &HashMap<String, WasmTypeEvidence>,
  closures: &HashMap<String, Arc<InlineClosure>>,
  visiting: &mut HashSet<String>,
  predicate: &mut F,
) -> bool
where
  F: FnMut(&[Calcit], &HashMap<String, WasmTypeEvidence>, &HashMap<String, Arc<InlineClosure>>, &mut HashSet<String>) -> bool,
{
  if !expr_syntactically_contains_recur(expr) {
    return false;
  }
  let Calcit::List(items) = expr else {
    return false;
  };
  let Some(head) = items.first() else {
    return false;
  };
  if matches!(head, Calcit::Proc(CalcitProc::Recur)) {
    return predicate(&items.drop_left().to_vec(), scope, closures, visiting);
  }
  if matches!(head, Calcit::Syntax(CalcitSyntax::Defn, _) | Calcit::Fn { .. }) {
    return false;
  }
  if matches!(head, Calcit::Syntax(CalcitSyntax::If, _)) && (3..=4).contains(&items.len()) {
    if any_reachable_recur(ctx, &items[1], scope, closures, visiting, predicate) {
      return true;
    }
    let then_has_recur = expr_syntactically_contains_recur(&items[2]);
    let else_has_recur = items.get(3).is_some_and(expr_syntactically_contains_recur);
    if !then_has_recur && !else_has_recur {
      return false;
    }
    if let Some(taken) = control_flow::static_predicate_condition_outcome_in_scope(
      ctx,
      &items[1],
      false,
      scope,
      closures,
      &control_flow::PredicateScope::default(),
      visiting,
    ) {
      return if taken {
        then_has_recur && any_reachable_recur(ctx, &items[2], scope, closures, visiting, predicate)
      } else {
        else_has_recur
          && items
            .get(3)
            .is_some_and(|alt| any_reachable_recur(ctx, alt, scope, closures, visiting, predicate))
      };
    }
    return (then_has_recur && any_reachable_recur(ctx, &items[2], scope, closures, visiting, predicate))
      || (else_has_recur
        && items
          .get(3)
          .is_some_and(|alt| any_reachable_recur(ctx, alt, scope, closures, visiting, predicate)));
  }
  if matches!(head, Calcit::Syntax(CalcitSyntax::Match, _)) && items.len() >= 3 {
    if any_reachable_recur(ctx, &items[1], scope, closures, visiting, predicate) {
      return true;
    }
    if !items.iter().skip(2).any(expr_syntactically_contains_recur) {
      return false;
    }
    let args = items.drop_left().to_vec();
    if let Some(shape) = calcit_core::codegen::destruct_list_match_shape(&args) {
      if super::type_evidence::destruct_list_subject_is_known_empty(&shape, scope) {
        return any_reachable_recur(ctx, shape.none_body, scope, closures, visiting, predicate);
      }
      if any_reachable_recur(ctx, shape.none_body, scope, closures, visiting, predicate) {
        return true;
      }
      if !expr_syntactically_contains_recur(shape.some_body) {
        return false;
      }
      let branch_scope = destruct_list_branch_bindings(ctx, &shape, scope, closures, visiting);
      return any_reachable_recur(ctx, shape.some_body, &branch_scope, closures, visiting, predicate);
    }
    let mut branches = control_flow::match_branches(items.iter().skip(2));
    if !branches.iter().any(|b| expr_syntactically_contains_recur(b)) {
      return false;
    }
    let subject_ev = infer_wasm_evidence_in_scope(ctx, &items[1], scope, closures, visiting);
    if let Some(shape) = subject_ev.as_ref().and_then(|ev| ev.enum_slots.as_ref()) {
      shape.retain_branches(&mut branches);
    }
    return branches.into_iter().any(|branch| {
      let Calcit::List(pair) = branch else {
        return false;
      };
      let Some(body) = pair.get(1) else {
        return false;
      };
      if !expr_syntactically_contains_recur(body) {
        return false;
      }
      let mut branch_scope = scope.clone();
      if let Some(Calcit::List(pat_xs)) = pair.first() {
        for binding in pat_xs.iter().skip(1) {
          if let Calcit::Local(CalcitLocal { sym, .. }) | Calcit::Symbol { sym, .. } = binding {
            branch_scope.remove(sym.as_ref());
          }
        }
      }
      any_reachable_recur(ctx, body, &branch_scope, closures, visiting, predicate)
    });
  }
  if matches!(head, Calcit::Syntax(CalcitSyntax::CoreLet, _))
    && items.len() >= 3
    && let Some(Calcit::List(pair)) = items.get(1)
  {
    if pair.is_empty() {
      return items
        .iter()
        .skip(2)
        .any(|item| any_reachable_recur(ctx, item, scope, closures, visiting, predicate));
    }
    if pair.len() == 2 {
      if any_reachable_recur(ctx, &pair[1], scope, closures, visiting, predicate) {
        return true;
      }
      if !items.iter().skip(2).any(expr_syntactically_contains_recur) {
        return false;
      }
      let name = match &pair[0] {
        Calcit::Local(local) => local.sym.as_ref(),
        Calcit::Symbol { sym, .. } => sym.as_ref(),
        _ => return false,
      };
      let rhs_ev = infer_wasm_evidence_in_scope(ctx, &pair[1], scope, closures, visiting)
        .unwrap_or_else(|| WasmTypeEvidence::contract(DYNAMIC_TYPE.clone()));
      let mut body_scope = scope.clone();
      body_scope.insert(name.to_owned(), rhs_ev);
      let mut body_closures = closures.clone();
      if let Some(closure) = resolve_inline_closure_in_scope(ctx, &pair[1], scope, closures) {
        body_closures.insert(name.to_owned(), closure);
      } else {
        body_closures.remove(name);
      }
      return items
        .iter()
        .skip(2)
        .any(|item| any_reachable_recur(ctx, item, &body_scope, &body_closures, visiting, predicate));
    }
  }
  items
    .iter()
    .any(|item| any_reachable_recur(ctx, item, scope, closures, visiting, predicate))
}

fn any_recur_arg_widens_to_boxed(
  ctx: &WasmGenCtx,
  expr: &Calcit,
  param_idx: usize,
  entry_ev: &WasmTypeEvidence,
  scope: &HashMap<String, WasmTypeEvidence>,
  closures: &HashMap<String, Arc<InlineClosure>>,
  visiting: &mut HashSet<String>,
) -> bool {
  any_reachable_recur(
    ctx,
    expr,
    scope,
    closures,
    visiting,
    &mut |args, branch_scope, branch_closures, visiting| {
      let Some(arg_expr) = args.get(param_idx) else {
        return false;
      };
      let next_ev = infer_wasm_evidence_in_scope(ctx, arg_expr, branch_scope, branch_closures, visiting);
      match next_ev {
        None => true,
        Some(ev) => !ev.annotation.is_proven_for(&entry_ev.annotation) || ev.storage == OpenStorage::Boxed,
      }
    },
  )
}

pub(super) fn destruct_list_subject_is_known_empty(
  shape: &calcit_core::codegen::DestructListMatch<'_>,
  scope: &HashMap<String, WasmTypeEvidence>,
) -> bool {
  matches!(shape.subject, Calcit::Local(local)
    if matches!(scope.get(local.sym.as_ref()).and_then(|ev| ev.element_constructor.as_ref()), Some(ListConstructors::Empty)))
}

/// Static branch folding on an unchanged parameter can eliminate every back edge from this invocation.
pub(super) fn has_reachable_recur(
  ctx: &WasmGenCtx,
  body: &[Calcit],
  scope: &HashMap<String, WasmTypeEvidence>,
  closures: &HashMap<String, Arc<InlineClosure>>,
  visiting: &mut HashSet<String>,
) -> bool {
  body
    .iter()
    .any(|form| any_reachable_recur(ctx, form, scope, closures, visiting, &mut |_, _, _, _| true))
}

// A call argument describes the first iteration only. The loop emitter validates
// back edges separately, so return inference cannot export that initial layout.
fn forget_recurrent_enum_layouts(
  ctx: &WasmGenCtx,
  closure: &InlineClosure,
  types: &mut HashMap<String, WasmTypeEvidence>,
  closures: &HashMap<String, Arc<InlineClosure>>,
  visiting: &mut HashSet<String>,
) {
  if closure.params.iter().any(|param| {
    types.get(param).is_some_and(|ev| {
      ev.element_constructor.is_some() || ev.literal_fields.is_some() || ev.enum_slots.is_some() || ev.has_nominal_enum_type()
    })
  }) && has_reachable_recur(ctx, &closure.body, types, closures, visiting)
  {
    for param in &closure.params {
      if let Some(ev) = types.get_mut(param) {
        ev.element_constructor = None;
        ev.literal_fields = None;
        if ev.has_nominal_enum_type() {
          *ev = WasmTypeEvidence::contract(DYNAMIC_TYPE.clone());
        } else {
          ev.enum_slots = None;
        }
      }
    }
  }
}

pub(super) fn infer_inline_closure_result_with_evidences(
  ctx: &WasmGenCtx,
  closure: &Arc<InlineClosure>,
  arg_evidences: &[WasmTypeEvidence],
  visiting: &mut HashSet<String>,
) -> Option<WasmTypeEvidence> {
  if !closure.accepts(arg_evidences.len()) || visiting.len() >= 16 {
    return None;
  }
  let visit_key = format!("inline-closure:{:p}", Arc::as_ptr(closure));
  if !visiting.insert(visit_key.clone()) {
    return None;
  }
  let mut body_types = closure.captured_local_types.clone();
  let body_closures = closure.captured_closures.clone();
  let positional = closure.positional();
  for (idx, param) in closure.params.iter().take(positional).enumerate() {
    if let Some(ev) = arg_evidences.get(idx) {
      body_types.insert(param.clone(), ev.clone());
    } else if idx >= positional - closure.option_types.len() {
      if let Ok(none) = nominal_option_none_expression()
        && let Some(ev) = infer_wasm_value_evidence(ctx, &none)
      {
        body_types.insert(param.clone(), ev);
      } else {
        body_types.insert(param.clone(), WasmTypeEvidence::contract(DYNAMIC_TYPE.clone()));
      }
    } else {
      body_types.insert(param.clone(), WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Nil)));
    }
  }
  if closure.rest {
    body_types.insert(
      closure.params[positional].clone(),
      WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::List(DYNAMIC_TYPE.clone()))),
    );
  }
  forget_recurrent_enum_layouts(ctx, closure, &mut body_types, &body_closures, visiting);
  let executable = closure
    .body
    .iter()
    .filter(|expr| !super::specialization::is_closure_metadata_hint(expr))
    .collect::<Vec<_>>();
  let mut result = executable
    .last()
    .and_then(|tail| infer_wasm_evidence_in_scope(ctx, tail, &body_types, &body_closures, visiting));
  refine_inline_closure_return_evidence(ctx, closure, executable.last(), &body_types, &body_closures, visiting, &mut result);
  visiting.remove(&visit_key);
  result
}

pub(super) fn infer_inline_closure_result(
  ctx: &WasmGenCtx,
  closure: &Arc<InlineClosure>,
  args: &[Calcit],
  local_types: &HashMap<String, WasmTypeEvidence>,
  closures: &HashMap<String, Arc<InlineClosure>>,
  visiting: &mut HashSet<String>,
) -> Option<WasmTypeEvidence> {
  if !closure.accepts(args.len()) || visiting.len() >= 16 {
    return None;
  }
  let visit_key = format!("inline-closure:{:p}", Arc::as_ptr(closure));
  if !visiting.insert(visit_key.clone()) {
    return None;
  }
  let mut body_types = closure.captured_local_types.clone();
  let mut body_closures = closure.captured_closures.clone();
  let positional = closure.positional();
  for (idx, param) in closure.params.iter().take(positional).enumerate() {
    if let Some(arg) = args.get(idx) {
      if let Some(arg_closure) = resolve_inline_closure_in_scope(ctx, arg, local_types, closures) {
        body_types.remove(param);
        body_closures.insert(param.clone(), arg_closure);
      } else {
        body_closures.remove(param);
        let mut evidence = infer_wasm_evidence_in_scope(ctx, arg, local_types, closures, visiting)
          .unwrap_or_else(|| WasmTypeEvidence::contract(DYNAMIC_TYPE.clone()));
        if let Some(expected_ty) = closure.arg_types.get(idx) {
          let exp_param = expand_wasm_value_type(expected_ty);
          if !matches!(exp_param.as_ref(), CalcitTypeAnnotation::Dynamic)
            && let Some(boxed_storage) =
              assert_type_boxable_in_scope(ctx, arg, exp_param.as_ref(), &evidence, local_types, closures, visiting)
          {
            evidence.storage = boxed_storage;
          }
        }
        body_types.insert(param.clone(), evidence);
      }
    } else {
      body_closures.remove(param);
      if idx >= positional - closure.option_types.len() {
        if let Ok(none) = nominal_option_none_expression()
          && let Some(ev) = infer_wasm_value_evidence(ctx, &none)
        {
          body_types.insert(param.clone(), ev);
        } else {
          body_types.insert(param.clone(), WasmTypeEvidence::contract(DYNAMIC_TYPE.clone()));
        }
      } else {
        body_types.insert(param.clone(), WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Nil)));
      }
    }
  }
  if closure.rest {
    body_closures.remove(&closure.params[positional]);
    body_types.insert(
      closure.params[positional].clone(),
      WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::List(DYNAMIC_TYPE.clone()))),
    );
  }
  if args.len() < positional
    && let Some(recur_args) = closure.body.iter().find_map(find_first_recur_args)
  {
    let mut joined_opt = Vec::new();
    for (idx, param) in closure.params.iter().enumerate().take(positional).skip(args.len()) {
      if let Some(r_arg) = recur_args.get(idx)
        && let Some(init_ev) = body_types.get(param).cloned()
      {
        let r_ev = infer_wasm_evidence_in_scope(ctx, r_arg, &body_types, &body_closures, visiting);
        joined_opt.push((param.clone(), join_optional_recur_evidence(init_ev, r_ev)));
      }
    }
    for (param, ev) in joined_opt {
      body_types.insert(param, ev);
    }
  }
  forget_recurrent_enum_layouts(ctx, closure, &mut body_types, &body_closures, visiting);
  let executable = closure
    .body
    .iter()
    .filter(|expr| !super::specialization::is_closure_metadata_hint(expr))
    .collect::<Vec<_>>();
  let mut result = executable
    .last()
    .and_then(|tail| infer_wasm_evidence_in_scope(ctx, tail, &body_types, &body_closures, visiting));
  refine_inline_closure_return_evidence(ctx, closure, executable.last(), &body_types, &body_closures, visiting, &mut result);
  visiting.remove(&visit_key);
  result
}

pub(super) fn infer_param_call_arity(param_name: &str, exprs: &[Calcit]) -> Option<usize> {
  fn scan(param_name: &str, expr: &Calcit, found: &mut Option<usize>) -> bool {
    let Calcit::List(items) = expr else {
      return true;
    };
    if let Some(Calcit::Local(local)) = items.first()
      && local.sym.as_ref() == param_name
    {
      let arity = items.len() - 1;
      match *found {
        None => *found = Some(arity),
        Some(prev) if prev != arity => return false,
        _ => {}
      }
    }
    items.iter().all(|child| scan(param_name, child, found))
  }
  let mut found = None;
  for expr in exprs {
    if !scan(param_name, expr, &mut found) {
      return None;
    }
  }
  found
}

/// Project a tail step to its next accumulator for analysis only. Require every
/// back edge to advance the same tail and preserve the other formal parameters.
fn fold_next_accumulator(expr: &Calcit, params: &[String], acc: usize, subject: usize, tail: &str) -> Option<Calcit> {
  let Calcit::List(items) = expr else { return None };
  match items.first()? {
    Calcit::Proc(CalcitProc::Recur) if items.len() == params.len() + 1 => {
      for (index, param) in params.iter().enumerate() {
        let expected = if index == subject { tail } else { param.as_str() };
        if index != acc && !matches!(&items[index+1], Calcit::Local(local) if local.sym.as_ref() == expected) {
          return None;
        }
      }
      let next_acc = items.get(acc + 1)?;
      find_first_recur_args(next_acc).is_none().then(|| next_acc.clone())
    }
    Calcit::Syntax(CalcitSyntax::If, _) if items.len() == 4 && find_first_recur_args(&items[1]).is_none() => {
      let project = |branch| fold_next_accumulator(branch, params, acc, subject, tail);
      Some(Calcit::from(vec![
        items[0].clone(),
        items[1].clone(),
        project(&items[2])?,
        project(&items[3])?,
      ]))
    }
    Calcit::Syntax(CalcitSyntax::CoreLet, _) if items.len() == 3 => {
      let Calcit::List(binding) = &items[1] else { return None };
      let Calcit::Local(local) = binding.first()? else { return None };
      if binding.len() != 2
        || find_first_recur_args(&binding[1]).is_some()
        || local.sym.as_ref() == tail
        || params.iter().any(|p| p == local.sym.as_ref())
      {
        return None;
      }
      Some(Calcit::from(vec![
        items[0].clone(),
        items[1].clone(),
        fold_next_accumulator(&items[2], params, acc, subject, tail)?,
      ]))
    }
    _ => None,
  }
}

/// Prove the accumulator of a list fold by induction over its tail. The step
/// sees only the candidate invariant, never properties unique to the first call.
fn list_fold_invariant(
  ctx: &WasmGenCtx,
  body: &[Calcit],
  params: &[String],
  scope: &HashMap<String, WasmTypeEvidence>,
  visiting: &mut HashSet<String>,
) -> Option<(String, WasmTypeEvidence)> {
  let mut forms = body
    .iter()
    .filter(|form| !calcit_core::builtins::syntax::is_function_metadata_hint(form));
  let Calcit::List(matched) = forms.next()? else { return None };
  if forms.next().is_some() || !matches!(matched.first(), Some(Calcit::Syntax(CalcitSyntax::Match, _))) {
    return None;
  }
  let args = matched.drop_left().to_vec();
  let shape = calcit_core::codegen::destruct_list_match_shape(&args)?;
  let (Calcit::Local(subject), Calcit::Local(acc)) = (shape.subject, shape.none_body) else {
    return None;
  };
  if acc.sym == subject.sym {
    return None;
  }
  let head = shape.head?;
  let tail = shape.tail?;
  if params.iter().any(|p| p == head.as_ref() || p == tail.as_ref()) {
    return None;
  }
  let acc_idx = params.iter().position(|p| p == acc.sym.as_ref())?;
  let subject_idx = params.iter().position(|p| p == subject.sym.as_ref())?;
  let step = fold_next_accumulator(shape.some_body, params, acc_idx, subject_idx, tail)?;
  let input = scope.get(acc.sym.as_ref())?;
  let mut candidate = WasmTypeEvidence {
    storage: input.storage.clone(),
    element_constructor: input
      .element_constructor
      .clone()
      .filter(|s| matches!(s, ListConstructors::EnumElements(_) | ListConstructors::Empty)),
    ..WasmTypeEvidence::contract(input.annotation.clone())
  };
  let list = scope.get(subject.sym.as_ref())?;
  let item = list
    .known_list_element()
    .or_else(|| match expand_wasm_value_type(&list.annotation).as_ref() {
      CalcitTypeAnnotation::List(item) => Some(WasmTypeEvidence::contract(item.clone())),
      _ => None,
    })?;
  let mut iteration = scope.clone();
  let mut remainder = WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::List(item.annotation.clone())));
  // A tail shares facts about every element, but cannot inherit an indexed fact.
  if matches!(list.element_constructor, Some(ListConstructors::EnumElements(_))) {
    remainder.element_constructor.clone_from(&list.element_constructor);
  }
  let mut item = item;
  match &list.storage {
    OpenStorage::ListOf(slot) => {
      item.storage = *slot.clone();
      remainder.storage.clone_from(&list.storage);
    }
    OpenStorage::Boxed => {
      item.storage = OpenStorage::Boxed;
      remainder.storage = OpenStorage::Boxed;
    }
    OpenStorage::Unspecified => {}
    _ => return None,
  }
  iteration.insert(subject.sym.to_string(), remainder.clone());
  iteration.insert(tail.to_string(), remainder);
  iteration.insert(head.to_string(), item);
  // The first back edge can introduce new variants. Accept the widened shape
  // only if a second step over that shape proves it is closed under iteration.
  for _ in 0..2 {
    iteration.insert(acc.sym.to_string(), candidate.clone());
    let next = infer_wasm_evidence_in_scope(ctx, &step, &iteration, &HashMap::new(), visiting)?;
    if expand_wasm_value_type(&candidate.annotation) != expand_wasm_value_type(&next.annotation) || candidate.storage != next.storage {
      return None;
    }
    let constructors = ListConstructors::join(candidate.element_constructor.as_ref(), next.element_constructor.as_ref());
    if constructors == candidate.element_constructor {
      return Some((acc.sym.to_string(), candidate));
    }
    candidate.element_constructor = constructors;
  }
  None
}

pub(super) fn infer_wasm_callable_result(
  ctx: &WasmGenCtx,
  expr: &Calcit,
  args: &[Calcit],
  locals: &HashMap<String, WasmTypeEvidence>,
  closures: &HashMap<String, Arc<InlineClosure>>,
  visiting: &mut HashSet<String>,
) -> Option<WasmTypeEvidence> {
  let static_declared = infer_static_type_from_expr(expr);
  let mut declared = static_declared.clone().unwrap_or_else(|| DYNAMIC_TYPE.clone());
  let mut callback_returns_boxed = false;
  let mut inferred_from_signature = false;
  let Calcit::List(items) = expr else {
    return static_declared.map(WasmTypeEvidence::contract);
  };
  let mut cached_args: Vec<Option<Option<WasmTypeEvidence>>> = vec![None; args.len()];
  let infer_arg =
    |idx: usize, cached_args: &mut [Option<Option<WasmTypeEvidence>>], visiting: &mut HashSet<String>| -> Option<WasmTypeEvidence> {
      if let Some(cached) = cached_args.get(idx).and_then(|slot| slot.as_ref()) {
        return cached.clone();
      }
      let inferred = infer_wasm_evidence_in_scope(ctx, &args[idx], locals, closures, visiting);
      if let Some(slot) = cached_args.get_mut(idx) {
        *slot = Some(inferred.clone());
      }
      inferred
    };
  if let Some(head) = items.first()
    && let Some(key) = direct_definition_reference(head).or_else(|| match head {
      Calcit::Fn { info, .. } if !info.def_ns.is_empty() && !info.name.is_empty() && !info.name.starts_with("fn") => {
        Some(format!("{}/{}", info.def_ns, info.name))
      }
      _ => None,
    })
    && let Some((ns, def)) = key.rsplit_once('/')
    && let Some(signature) = program::lookup_def_schema(ns, def).resolve_to_fn()
  {
    if signature.return_type.contains_type_var() {
      let mut bindings = TypeBindings::new();
      let mut matched = true;
      for (index, argument) in args.iter().enumerate() {
        let Some(expected) = signature.arg_types.get(index).or(signature.rest_type.as_ref()) else {
          matched = false;
          break;
        };
        if let Some(expected_fn) = expected.resolve_to_fn()
          && let Some(closure) = resolve_inline_closure_in_scope(ctx, inline_closure_tail(argument).1, locals, closures)
        {
          let param_evs = expected_fn
            .arg_types
            .iter()
            .map(|t| {
              let sub = replace_unbound_type_vars_with_never(&t.substitute_type_vars(&bindings));
              WasmTypeEvidence {
                storage: if contains_open_dynamic(&sub) {
                  OpenStorage::Boxed
                } else {
                  OpenStorage::Unspecified
                },
                ..WasmTypeEvidence::contract(sub)
              }
            })
            .collect::<Vec<_>>();
          if let Some(ret_ev) = infer_inline_closure_result_with_evidences(ctx, &closure, &param_evs, visiting)
            && !ret_ev
              .annotation
              .prove_available_bindings(&expected_fn.return_type, &mut bindings)
              .is_mismatch()
          {
            callback_returns_boxed |= ret_ev.storage.has_boxed_slots();
            continue;
          }
        }
        let Some(actual) = infer_arg(index, &mut cached_args, visiting) else {
          matched = false;
          break;
        };
        let actual_ty = actual.scalar_origin.as_ref().unwrap_or(&actual.annotation);
        if !prove_wasm_arg_bindings(actual_ty, expected, &mut bindings) {
          matched = false;
          break;
        }
      }
      if matched {
        let substituted = replace_unbound_type_vars_with_never(&signature.return_type.substitute_type_vars(&bindings));
        if !substituted.contains_type_var()
          && (declared.contains_type_var()
            || matches!(
              declared.as_ref(),
              CalcitTypeAnnotation::Dynamic
                | CalcitTypeAnnotation::List(_)
                | CalcitTypeAnnotation::Map(_, _)
                | CalcitTypeAnnotation::Set(_)
            ))
        {
          declared = substituted;
          inferred_from_signature = true;
        }
      }
    } else if static_declared
      .as_ref()
      .is_none_or(|ty| nil_type_evidence_is_open(&expand_wasm_value_type(ty)))
      && !nil_type_evidence_is_open(&signature.return_type)
      && (0..args.len()).all(|idx| {
        infer_arg(idx, &mut cached_args, visiting)
          .is_some_and(|ev| ev.storage.has_boxed_slots() || !nil_type_evidence_is_open(&ev.annotation))
      })
    {
      declared = signature.return_type.clone();
      inferred_from_signature = true;
    }
  }
  let any_unproven_open_non_fn = (0..args.len()).any(|idx| {
    infer_arg(idx, &mut cached_args, visiting).is_some_and(|ev| {
      contains_open_dynamic(&ev.annotation)
        && !matches!(
          expand_wasm_value_type(&ev.annotation).as_ref(),
          CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn
        )
        && !ev.storage.has_boxed_slots()
        && !expr_with_evidence_boxable_as_boxed_in_scope(ctx, &args[idx], &ev, locals, closures, visiting)
    })
  });
  let call_returns_boxed_dynamic = contains_open_dynamic(&declared)
    && !any_unproven_open_non_fn
    && (callback_returns_boxed
      || direct_definition_reference(&items[0])
        .and_then(|key| ctx.static_fn_defs.get(&key))
        .is_some_and(|def| def.recursive_name.is_some() && def.arg_types.iter().any(contains_open_dynamic))
      || (0..args.len()).any(|idx| {
        infer_arg(idx, &mut cached_args, visiting)
          .is_some_and(|ev| ev.storage.has_boxed_slots() && contains_open_dynamic(&ev.annotation))
      }));
  let boxed_fallback = || {
    (static_declared.is_some() || inferred_from_signature).then(|| {
      let storage = if call_returns_boxed_dynamic {
        match expand_wasm_value_type(&declared).as_ref() {
          CalcitTypeAnnotation::List(elem) if matches!(expand_wasm_value_type(elem).as_ref(), CalcitTypeAnnotation::List(_)) => {
            OpenStorage::ListOf(Box::new(OpenStorage::ListOf(Box::new(OpenStorage::Boxed))))
          }
          CalcitTypeAnnotation::List(_) => OpenStorage::ListOf(Box::new(OpenStorage::Boxed)),
          CalcitTypeAnnotation::Map(_, _) => OpenStorage::MapValues(Box::new(OpenStorage::Boxed)),
          _ => OpenStorage::Boxed,
        }
      } else {
        OpenStorage::Unspecified
      };
      WasmTypeEvidence {
        storage,
        ..WasmTypeEvidence::contract(declared.clone())
      }
    })
  };
  let list_of_enums = matches!(
    expand_wasm_value_type(&declared).as_ref(),
    CalcitTypeAnnotation::List(elem)
      if elem.resolve_to_enum().is_some()
        || matches!(expand_wasm_value_type(elem).as_ref(), CalcitTypeAnnotation::AnonymousEnum)
  );
  if !list_of_enums
    && declared.resolve_to_enum().is_none()
    && declared.resolve_to_struct().is_none()
    && !matches!(declared.as_ref(), CalcitTypeAnnotation::AnonymousEnum)
    && !wasm_type_requires_scalar_specialization(&declared)
  {
    return boxed_fallback();
  }
  let (key, params, body, expected) = match items.first()? {
    Calcit::Fn { id, info } if info.scope.is_empty() && matches!(info.args.as_ref(), CalcitFnArgs::Args(_)) => (
      format!("fn:{id}"),
      fn_param_names(&info.args),
      info.body.clone(),
      info.arg_types.clone(),
    ),
    head => {
      let Some(key) = direct_definition_reference(head) else {
        return boxed_fallback();
      };
      let Some(definition) = ctx.static_fn_defs.get(&key).filter(|definition| definition.fixed_arity) else {
        return boxed_fallback();
      };
      (
        key,
        definition.params.clone(),
        definition.body.clone(),
        definition.arg_types.clone(),
      )
    }
  };
  if params.len() != args.len() || expected.len() != args.len() || visiting.len() >= 16 || visiting.contains(&key) {
    return boxed_fallback();
  }
  let mut body_closures = HashMap::new();
  let mut initial_scope = HashMap::with_capacity(params.len());
  let mut bindings = TypeBindings::new();
  let mut args_matched = true;
  for (idx, (name, expected)) in params.iter().zip(&expected).enumerate() {
    let Some(actual) = infer_arg(idx, &mut cached_args, visiting) else {
      args_matched = false;
      break;
    };
    if !prove_wasm_arg_bindings(&actual.annotation, expected, &mut bindings) {
      args_matched = false;
      break;
    }
    initial_scope.insert(name.clone(), actual);
  }
  if !args_matched {
    return boxed_fallback();
  }
  visiting.insert(key.clone());
  let scope = (|| {
    let mut scope = initial_scope;
    let has_recur = has_reachable_recur(ctx, &body, &scope, &body_closures, visiting);
    let invariant = if has_recur && scope.values().any(|ev| ev.element_constructor.is_some()) {
      list_fold_invariant(ctx, &body, &params, &scope, visiting)
    } else {
      None
    };
    let original_scope = scope.clone();
    for (param_idx, ((name, argument), expected)) in params.iter().zip(args).zip(&expected).enumerate() {
      let actual = scope.get_mut(name)?;
      // A back edge can change the concrete type behind Dynamic or AnyEnum.
      let parameter_type = expand_wasm_value_type(expected);
      let open = matches!(
        parameter_type.as_ref(),
        CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::AnonymousEnum
      );
      if has_recur {
        actual.element_constructor = None;
        actual.literal_fields = None;
      }
      let recurrent = (open || actual.enum_slots.is_some()) && has_recur;
      if recurrent {
        actual.enum_slots = None;
      }
      if let Some((acc, proven)) = &invariant
        && acc == name
      {
        *actual = proven.clone();
        continue;
      }
      if open && recurrent {
        let entry_ty = expand_wasm_value_type(actual.scalar_origin.as_ref().unwrap_or(&actual.annotation));
        let entry_boxable = actual.storage == OpenStorage::Boxed
          || proven_scalar_kind(&entry_ty).is_some()
          || ContainerSlotKind::from_type_annotation(&entry_ty) == ContainerSlotKind::ExactHeapPtr;
        let widens_to_boxed = matches!(parameter_type.as_ref(), CalcitTypeAnnotation::Dynamic)
          && entry_boxable
          && body
            .iter()
            .any(|form| any_recur_arg_widens_to_boxed(ctx, form, param_idx, actual, &original_scope, &body_closures, visiting));
        let mut widened = WasmTypeEvidence::contract(parameter_type);
        widened.storage = if widens_to_boxed {
          OpenStorage::Boxed
        } else {
          actual.storage.clone()
        };
        *actual = widened;
      } else if let Some(closure) = resolve_inline_closure_in_scope(ctx, argument, locals, closures) {
        body_closures.insert(name.clone(), closure);
      }
    }
    Some(scope)
  })();
  let Some(scope) = scope else {
    visiting.remove(&key);
    return boxed_fallback();
  };
  let inferred = body
    .iter()
    .rfind(|form| !calcit_core::builtins::syntax::is_function_metadata_hint(form))
    .and_then(|tail| infer_wasm_evidence_in_scope(ctx, tail, &scope, &body_closures, visiting));
  visiting.remove(&key);
  inferred
    .filter(|actual| {
      (static_declared.is_none() && !inferred_from_signature)
        || actual.annotation.is_proven_for(&declared)
        || matches!(
          (actual.annotation.as_ref(), declared.as_ref()),
          (CalcitTypeAnnotation::Tuple(slots), CalcitTypeAnnotation::List(inner))
            if slots.iter().all(|slot| slot.is_proven_for(inner))
        )
    })
    .map(|mut actual| {
      // A list of operations may grow or change constructor on a back edge.
      // Only a heterogeneous fixed tuple needs position-specific payload types.
      let heterogeneous = matches!(actual.annotation.as_ref(), CalcitTypeAnnotation::Tuple(slots)
        if slots.windows(2).any(|pair| pair[0] != pair[1]));
      if list_of_enums && !heterogeneous {
        actual.annotation = declared.clone();
      }
      if call_returns_boxed_dynamic && actual.storage == OpenStorage::Unspecified {
        actual.storage = OpenStorage::Boxed;
      }
      actual
    })
    .or_else(boxed_fallback)
}

pub(super) fn proven_scalar_kind(annotation: &CalcitTypeAnnotation) -> Option<&'static str> {
  match annotation {
    CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => Some("number"),
    CalcitTypeAnnotation::Bool => Some("bool"),
    CalcitTypeAnnotation::Nil => Some("nil"),
    CalcitTypeAnnotation::Unit => Some("unit"),
    CalcitTypeAnnotation::Tag => Some("tag"),
    CalcitTypeAnnotation::EnumDef(_) => Some("enum-def"),
    CalcitTypeAnnotation::StructDef(_) => Some("struct-def"),
    CalcitTypeAnnotation::Custom(value) if matches!(value.as_ref(), Calcit::Tag(tag) if tag.ref_str() == "enum-def") => {
      Some("enum-def")
    }
    CalcitTypeAnnotation::Custom(value) if matches!(value.as_ref(), Calcit::Tag(tag) if tag.ref_str() == "struct-def") => {
      Some("struct-def")
    }
    _ => None,
  }
}

pub(super) fn nil_type_evidence_is_open(annotation: &CalcitTypeAnnotation) -> bool {
  match annotation {
    CalcitTypeAnnotation::Dynamic
    | CalcitTypeAnnotation::Nullable(_, NullableOrigin::JsHost)
    | CalcitTypeAnnotation::TypeVar(_)
    | CalcitTypeAnnotation::TypeSlot(_)
    | CalcitTypeAnnotation::Trait(_)
    | CalcitTypeAnnotation::TraitSet(_) => true,
    CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred) => nil_type_evidence_is_open(inner),
    _ => false,
  }
}

pub(super) fn wasm_non_nil_value_is_nonzero(annotation: &CalcitTypeAnnotation) -> bool {
  matches!(
    annotation,
    CalcitTypeAnnotation::String
      | CalcitTypeAnnotation::Tag
      | CalcitTypeAnnotation::List(_)
      | CalcitTypeAnnotation::Map(_, _)
      | CalcitTypeAnnotation::Set(_)
      | CalcitTypeAnnotation::Buffer
      | CalcitTypeAnnotation::StructValue(_)
      | CalcitTypeAnnotation::EnumValue(_)
      | CalcitTypeAnnotation::AnonymousEnum
      | CalcitTypeAnnotation::Struct(_, _)
      | CalcitTypeAnnotation::Enum(_, _)
      | CalcitTypeAnnotation::StructDef(_)
      | CalcitTypeAnnotation::EnumDef(_)
      | CalcitTypeAnnotation::Any
      | CalcitTypeAnnotation::DynTrait(_)
  )
}

/// A scalar condition is either statically decided or has an unambiguous
/// nonzero representation. Numeric zero is never a false Calcit value.
pub(super) fn wasm_type_has_ambiguous_nil_join(annotation: &CalcitTypeAnnotation) -> bool {
  match annotation {
    CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred) => {
      let expanded = expand_wasm_value_type(inner);
      matches!(
        expanded.as_ref(),
        CalcitTypeAnnotation::Bool
          | CalcitTypeAnnotation::Number
          | CalcitTypeAnnotation::Numeric(_)
          | CalcitTypeAnnotation::Dynamic
          | CalcitTypeAnnotation::TypeVar(_)
      ) || wasm_type_has_ambiguous_nil_join(expanded.as_ref())
    }
    CalcitTypeAnnotation::Nullable(_, _) => true,
    _ => false,
  }
}

pub(super) fn wasm_type_requires_scalar_specialization(annotation: &CalcitTypeAnnotation) -> bool {
  let expanded = expand_wasm_value_type(&Arc::new(annotation.clone()));
  if nil_type_evidence_is_open(expanded.as_ref()) || wasm_type_has_ambiguous_nil_join(expanded.as_ref()) {
    return true;
  }
  match expanded.as_ref() {
    CalcitTypeAnnotation::Custom(_) => true,
    CalcitTypeAnnotation::Set(elem) => {
      sets::set_comparison_can_erase_kind(elem, elem, 0) || wasm_type_requires_scalar_specialization(elem)
    }
    CalcitTypeAnnotation::Map(k, v) => {
      sets::set_comparison_can_erase_kind(k, k, 0)
        || wasm_type_requires_scalar_specialization(k)
        || wasm_type_requires_scalar_specialization(v)
    }
    CalcitTypeAnnotation::List(elem) => wasm_type_requires_scalar_specialization(elem),
    CalcitTypeAnnotation::Tuple(items) => items.iter().any(|item| wasm_type_requires_scalar_specialization(item)),
    CalcitTypeAnnotation::TypeRef(_, args) | CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::Struct(_, args) => {
      args.iter().any(|arg| wasm_type_requires_scalar_specialization(arg))
    }
    _ => false,
  }
}

/// Parameters whose anonymous enum slots can specialize a representation-sensitive body.
pub(super) fn enum_shape_parameters(definition: &StaticFnDef) -> impl Iterator<Item = usize> + '_ {
  definition.arg_types.iter().enumerate().filter_map(|(index, expected)| {
    (definition.fixed_arity
      && definition.nil_sensitive
      && matches!(expand_wasm_value_type(expected).as_ref(), CalcitTypeAnnotation::AnonymousEnum))
    .then_some(index)
  })
}

pub(super) fn definition_requires_nil_specialization(definition: &StaticFnDef) -> bool {
  definition.nil_sensitive
    && definition
      .arg_types
      .iter()
      .any(|annotation| wasm_type_requires_scalar_specialization(annotation.as_ref()))
}

pub(super) fn definition_requires_trait_specialization(definition: &StaticFnDef) -> bool {
  definition.trait_sensitive && definition.arg_types.iter().any(|annotation| annotation.contains_type_var())
}

pub(super) fn function_requires_nil_specialization(ctx: &WasmGenCtx, qualified: &str, fallback: &str) -> bool {
  ctx
    .static_fn_defs
    .get(qualified)
    .or_else(|| ctx.static_fn_defs.get(fallback))
    .is_some_and(|definition| definition_requires_nil_specialization(definition))
}

pub(super) fn function_requires_trait_specialization(ctx: &WasmGenCtx, qualified: &str, fallback: &str) -> bool {
  ctx
    .static_fn_defs
    .get(qualified)
    .or_else(|| ctx.static_fn_defs.get(fallback))
    .is_some_and(|definition| definition_requires_trait_specialization(definition))
}

pub(super) fn reject_nil_specialized_spread_call(ctx: &WasmGenCtx, qualified: &str, fallback: &str) -> Result<(), String> {
  if function_requires_nil_specialization(ctx, qualified, fallback) {
    Err(format!(
      "E_WASM_NIL_TYPE_EVIDENCE: `{qualified}` cannot be called through a spread call before its generic argument type is known"
    ))
  } else {
    Ok(())
  }
}

pub(super) fn reject_trait_specialized_spread_call(ctx: &WasmGenCtx, qualified: &str, fallback: &str) -> Result<(), String> {
  if function_requires_trait_specialization(ctx, qualified, fallback) {
    Err(format!(
      "E_WASM_TRAIT_TYPE_EVIDENCE: `{qualified}` cannot be called through a spread call before its generic argument type is known"
    ))
  } else {
    Ok(())
  }
}

/// Returns true when an annotation directly mentions `Dynamic` anywhere inside its
/// container, tuple, enum, struct, union, or nullable structure.
pub(super) fn contains_open_dynamic(ty: &Arc<CalcitTypeAnnotation>) -> bool {
  let mut visited = HashSet::new();
  contains_open_dynamic_inner(ty, 0, &mut visited)
}

fn contains_open_dynamic_inner(ty: &Arc<CalcitTypeAnnotation>, depth: usize, visited: &mut HashSet<String>) -> bool {
  use CalcitTypeAnnotation as T;

  if depth >= 32 {
    return false;
  }
  let expanded = expand_wasm_value_type(ty);
  match expanded.as_ref() {
    T::Dynamic => true,
    T::Nullable(inner, _) | T::List(inner) | T::Set(inner) => contains_open_dynamic_inner(inner, depth + 1, visited),
    T::Map(k, v) => contains_open_dynamic_inner(k, depth + 1, visited) || contains_open_dynamic_inner(v, depth + 1, visited),
    T::Tuple(slots) => slots.iter().any(|slot| contains_open_dynamic_inner(slot, depth + 1, visited)),
    T::Enum(_, args) | T::Struct(_, args) | T::TypeRef(_, args) => {
      if args.iter().any(|arg| contains_open_dynamic_inner(arg, depth + 1, visited)) {
        return true;
      }
      if let Some(union_def) = expanded.resolve_to_union() {
        let key = union_def
          .definition_ref()
          .map(|r| r.to_string())
          .unwrap_or_else(|| union_def.name.ref_str().to_owned());
        if !visited.insert(key.clone()) {
          return false;
        }
        let open = union_def.checked_members().is_ok_and(|members| {
          members
            .iter()
            .any(|member| contains_open_dynamic_inner(&member.annotation, depth + 1, visited))
        });
        visited.remove(&key);
        return open;
      }
      false
    }
    _ => false,
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use calcit_core::calcit::{CalcitList, CalcitSymbolInfo, ImportInfo};
  use std::time::Instant;

  fn dummy_ctx() -> WasmGenCtx {
    WasmGenCtx::new(
      1,
      WasmCompileEnv {
        function_value_dependencies: Default::default(),
        dyn_traits: Default::default(),
        fn_index: HashMap::new(),
        fn_arity: HashMap::new(),
        fn_has_rest: HashMap::new(),
        fn_signatures: HashMap::new(),
        has_boxed_json_scalars: true,
        runtime_fn_index: HashMap::new(),
        tag_index: HashMap::new(),
        struct_layouts: Default::default(),
        enum_layouts: Default::default(),
        string_pool: HashMap::new(),
        atom_globals: HashMap::new(),
        atom_is_scalar: HashMap::new(),
        value_imports: HashMap::new(),
        static_fn_defs: HashMap::new(),
        instances: Default::default(),
        closures: Default::default(),
        host_imports: HashMap::new(),
        target: WasmTarget::Core,
        boundary: WasmBoundary::Native,
        world: WasiWorld::Command,
        wasi_http_stream: None,
        any_type_table: Default::default(),
      },
    )
  }

  #[test]
  fn syntactic_recur_scan_ignores_nested_fn_definitions() {
    let ns_ref: Arc<str> = Arc::from("tests.type-evidence");
    let recur = Calcit::from(vec![Calcit::Proc(CalcitProc::Recur), Calcit::Number(1.0)]);
    let nested_fn = Calcit::List(Arc::new(CalcitList::Vector(vec![
      Calcit::Syntax(CalcitSyntax::Defn, ns_ref.clone()),
      Calcit::Symbol {
        sym: Arc::from("inner"),
        info: Arc::new(CalcitSymbolInfo {
          at_ns: ns_ref,
          at_def: Arc::from("outer"),
        }),
        location: None,
      },
      Calcit::List(Arc::new(CalcitList::Vector(vec![]))),
      recur.clone(),
    ])));
    assert!(expr_syntactically_contains_recur(&recur));
    assert!(!expr_syntactically_contains_recur(&nested_fn));
  }

  #[test]
  fn nested_pairs_map_assoc_and_let_chain_infer_without_exponential_blowup() {
    let ns_ref: Arc<str> = Arc::from("tests.type-evidence");
    let core_ns: Arc<str> = Arc::from(calcit_core::calcit::CORE_NS);
    let sym_info = Arc::new(CalcitSymbolInfo {
      at_ns: ns_ref.clone(),
      at_def: Arc::from("deep"),
    });
    let core_import = |def: &str| {
      Calcit::Import(CalcitImport {
        ns: core_ns.clone(),
        def: Arc::from(def),
        info: Arc::new(ImportInfo::Core { at_ns: ns_ref.clone() }),
        def_id: None,
      })
    };
    let pairs_map_expr = |pairs: Vec<(Calcit, Calcit)>| {
      let mut list_items = vec![Calcit::Proc(CalcitProc::List)];
      for (k, v) in pairs {
        list_items.push(Calcit::from(vec![Calcit::Proc(CalcitProc::List), k, v]));
      }
      Calcit::from(vec![core_import("pairs-map"), Calcit::from(list_items)])
    };

    let mut expr = pairs_map_expr(vec![(Calcit::tag("leaf"), Calcit::Number(1.0))]);
    for depth in 0..24 {
      let var_name = format!("layer-{depth}");
      let var_sym = Calcit::Symbol {
        sym: Arc::from(var_name.as_str()),
        info: sym_info.clone(),
        location: None,
      };
      let mapped = pairs_map_expr(vec![
        (Calcit::tag("child"), var_sym.clone()),
        (Calcit::tag("depth"), Calcit::Number(depth as f64)),
      ]);
      let associated = Calcit::from(vec![
        Calcit::Proc(CalcitProc::NativeMapAssoc),
        mapped,
        Calcit::tag("label"),
        Calcit::Str(Arc::from("ok")),
      ]);
      expr = Calcit::from(vec![
        Calcit::Syntax(CalcitSyntax::CoreLet, ns_ref.clone()),
        Calcit::from(vec![var_sym, expr]),
        associated,
      ]);
    }

    let ctx = dummy_ctx();
    let started = Instant::now();
    let mut visiting = HashSet::new();
    assert!(!has_reachable_recur(
      &ctx,
      std::slice::from_ref(&expr),
      &ctx.local_types,
      &ctx.lambda_locals,
      &mut visiting,
    ));
    let ev = infer_wasm_value_evidence(&ctx, &expr).expect("deep pairs-map + assoc + let chain produces evidence");
    assert!(
      started.elapsed().as_secs_f64() < 1.0,
      "type evidence inference took too long: {:?}",
      started.elapsed()
    );
    assert!(matches!(
      expand_wasm_value_type(&ev.annotation).as_ref(),
      CalcitTypeAnnotation::Map(k, _) if matches!(k.as_ref(), CalcitTypeAnnotation::Tag)
    ));
  }
}
