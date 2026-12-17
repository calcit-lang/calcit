//! Nominal struct/enum/trait/match/dyn/any lowering, coercion, and method type resolution.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{
  CORE_NS, Calcit, CalcitEnumDef, CalcitImpl, CalcitList, CalcitProc, CalcitStructDef, CalcitTrait, CalcitTypeAnnotation,
  CompiledAnyTypeId, DYNAMIC_TYPE, canonical_type_hash, canonical_type_key,
};
use crate::program;

use super::ast::{TypedExpr, TypedExprKind, TypedLiteral, TypedMatchArm, TypedMatchPattern, TypedParam, TypedStructFieldUpdate};
use super::audit::is_dynamic_expr_type;
use super::call_inference::{
  infer_option_or_result_method_return_type, lookup_import_type, merge_branch_never_type_args, refine_never_type_slot,
};
use super::hof_specialize::{
  compose_fn_map_signature, extend_branch_join_member_forms, specialize_fn_map_left_callback, specialize_method_hof_callbacks,
  type_has_empty_never_slot,
};
use super::js_ffi::extract_external_traits_from_type;
use super::lower_expr::lower_expr;
use super::lower_program::{extract_tag_from_calcit, resolve_named_enum_def, resolve_named_struct_def, resolve_named_trait_def};
use super::{CURRENT_LOWERING_NS, normalize_lexical_type_vars, qualify_schema_type_refs_in_ns};

pub(super) fn lower_struct_construct_expr(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let struct_def = items.get(1).and_then(|proto| resolve_struct_def_from_expr(proto, scope, compiled));
  let mut fields = Vec::new();
  let mut seen_tags = HashSet::new();
  let raw_pairs: Vec<&Calcit> = items.iter().skip(2).collect();
  let mut all_static = raw_pairs.len().is_multiple_of(2);
  if all_static {
    for pair in raw_pairs.as_chunks::<2>().0 {
      if let Some(field_tag) = extract_tag_from_calcit(pair[0])
        && seen_tags.insert(field_tag.clone())
      {
        fields.push((field_tag, lower_expr(pair[1], scope, compiled)));
      } else {
        all_static = false;
        break;
      }
    }
  }
  if !all_static {
    let args: Vec<TypedExpr> = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
    let ty = match &struct_def {
      Some(def) if def.generics.is_empty() => Arc::new(CalcitTypeAnnotation::struct_type(def.clone())),
      _ => DYNAMIC_TYPE.clone(),
    };
    return TypedExpr {
      ty,
      kind: TypedExprKind::CallProc {
        proc: CalcitProc::NativeStruct,
        args,
      },
      location: None,
    };
  }
  let ty = match &struct_def {
    Some(def) => {
      let inferred = infer_struct_construct_type(def, &fields);
      coerce_struct_construct_fields(def, &inferred, &mut fields);
      inferred
    }
    None => DYNAMIC_TYPE.clone(),
  };
  TypedExpr {
    ty,
    kind: TypedExprKind::StructConstruct { struct_def, fields },
    location: None,
  }
}

pub(super) fn lower_direct_struct_def_call(
  struct_def: &Arc<CalcitStructDef>,
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let mut fields = Vec::new();
  let raw_pairs: Vec<&Calcit> = items.iter().skip(1).collect();
  for pair in raw_pairs.as_chunks::<2>().0 {
    if let Some(field_tag) = extract_tag_from_calcit(pair[0]) {
      fields.push((field_tag, lower_expr(pair[1], scope, compiled)));
    }
  }
  let ty = infer_struct_construct_type(struct_def, &fields);
  coerce_struct_construct_fields(struct_def, &ty, &mut fields);
  TypedExpr {
    ty,
    kind: TypedExprKind::StructConstruct {
      struct_def: Some(struct_def.clone()),
      fields,
    },
    location: None,
  }
}

pub(super) fn lower_struct_field_get_expr(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let target = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
    ty: DYNAMIC_TYPE.clone(),
    kind: TypedExprKind::Literal(TypedLiteral::Nil),
    location: None,
  });
  match items.first() {
    Some(Calcit::Proc(CalcitProc::NativeStructNth)) => {
      let field_index = match items.get(2) {
        Some(Calcit::Number(n)) if *n >= 0.0 => Some(*n as usize),
        _ => None,
      };
      let field = items
        .get(3)
        .and_then(extract_tag_from_calcit)
        .or_else(|| field_index.and_then(|idx| target.ty.resolve_to_struct().and_then(|s| s.fields.get(idx).cloned())))
        .unwrap_or_else(|| EdnTag(Arc::from("")));
      let ty = field_index
        .and_then(|idx| resolve_struct_field_by_index(&target.ty, idx))
        .or_else(|| resolve_struct_field_by_name(&target.ty, field.ref_str()).map(|(_, t)| t))
        .unwrap_or_else(|| DYNAMIC_TYPE.clone());
      TypedExpr {
        ty,
        kind: TypedExprKind::StructFieldGet {
          target: Box::new(target),
          field,
          field_index,
        },
        location: None,
      }
    }
    _ => {
      if items.len() == 3
        && let Some(raw_field) = items.get(2)
        && let Some(field) = extract_tag_from_calcit(raw_field)
      {
        let (field_index, ty) = match resolve_struct_field_by_name(&target.ty, field.ref_str()) {
          Some((idx, field_ty)) => (Some(idx), field_ty),
          None => (None, DYNAMIC_TYPE.clone()),
        };
        TypedExpr {
          ty,
          kind: TypedExprKind::StructFieldGet {
            target: Box::new(target),
            field,
            field_index,
          },
          location: None,
        }
      } else {
        let mut args = Vec::with_capacity(items.len().saturating_sub(1));
        args.push(target);
        args.extend(items.iter().skip(2).map(|e| lower_expr(e, scope, compiled)));
        TypedExpr {
          ty: DYNAMIC_TYPE.clone(),
          kind: TypedExprKind::CallProc {
            proc: CalcitProc::NativeStructGet,
            args,
          },
          location: None,
        }
      }
    }
  }
}

pub(super) fn lower_struct_field_update_expr(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let target = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
    ty: DYNAMIC_TYPE.clone(),
    kind: TypedExprKind::Literal(TypedLiteral::Nil),
    location: None,
  });
  let struct_def = target.ty.resolve_to_struct();
  let mut updates = Vec::new();
  let mut all_static = true;
  match items.first() {
    Some(Calcit::Proc(CalcitProc::NativeStructAssoc)) => {
      if items.len() == 4
        && let (Some(raw_field), Some(raw_val)) = (items.get(2), items.get(3))
        && let Some(field) = extract_tag_from_calcit(raw_field)
      {
        let field_index = struct_def.as_ref().and_then(|s| s.index_of(field.ref_str()));
        updates.push(TypedStructFieldUpdate {
          field,
          field_index,
          value: lower_expr(raw_val, scope, compiled),
        });
      } else {
        all_static = false;
      }
    }
    Some(Calcit::Proc(CalcitProc::NativeStructAssocAt)) => {
      if items.len() == 5
        && let (Some(Calcit::Number(idx)), Some(raw_field), Some(raw_val)) = (items.get(2), items.get(3), items.get(4))
        && let Some(field) = extract_tag_from_calcit(raw_field)
      {
        updates.push(TypedStructFieldUpdate {
          field,
          field_index: (*idx >= 0.0).then_some(*idx as usize),
          value: lower_expr(raw_val, scope, compiled),
        });
      } else {
        all_static = false;
      }
    }
    Some(Calcit::Proc(CalcitProc::NativeStructWith)) => {
      let rest: Vec<&Calcit> = items.iter().skip(2).collect();
      if rest.len().is_multiple_of(2) {
        for pair in rest.as_chunks::<2>().0 {
          if let Some(field) = extract_tag_from_calcit(pair[0]) {
            let field_index = struct_def.as_ref().and_then(|s| s.index_of(field.ref_str()));
            updates.push(TypedStructFieldUpdate {
              field,
              field_index,
              value: lower_expr(pair[1], scope, compiled),
            });
          } else {
            all_static = false;
            break;
          }
        }
      } else {
        all_static = false;
      }
    }
    Some(Calcit::Proc(CalcitProc::NativeStructWithAt)) => {
      let rest: Vec<&Calcit> = items.iter().skip(2).collect();
      if rest.len().is_multiple_of(3) {
        for triple in rest.as_chunks::<3>().0 {
          if let (Calcit::Number(idx), Some(field)) = (triple[0], extract_tag_from_calcit(triple[1])) {
            updates.push(TypedStructFieldUpdate {
              field,
              field_index: (*idx >= 0.0).then_some(*idx as usize),
              value: lower_expr(triple[2], scope, compiled),
            });
          } else {
            all_static = false;
            break;
          }
        }
      } else {
        all_static = false;
      }
    }
    _ => {
      all_static = false;
    }
  }
  if !all_static && let Some(Calcit::Proc(proc)) = items.first() {
    let ty = target.ty.clone();
    let mut args = Vec::with_capacity(items.len().saturating_sub(1));
    args.push(target);
    args.extend(items.iter().skip(2).map(|e| lower_expr(e, scope, compiled)));
    return TypedExpr {
      ty,
      kind: TypedExprKind::CallProc { proc: *proc, args },
      location: None,
    };
  }
  for update in &mut updates {
    let expected_field = update
      .field_index
      .and_then(|idx| resolve_struct_field_by_index(&target.ty, idx))
      .or_else(|| resolve_struct_field_by_name(&target.ty, update.field.ref_str()).map(|(_, t)| t));
    if let Some(expected_field) = expected_field
      && !is_dynamic_expr_type(&expected_field)
      && !expected_field.contains_type_var()
      && !type_has_empty_never_slot(&expected_field)
    {
      coerce_expr_to_expected_type(&mut update.value, &expected_field);
    }
  }
  let ty = target.ty.clone();
  TypedExpr {
    ty,
    kind: TypedExprKind::StructFieldUpdate {
      target: Box::new(target),
      updates,
    },
    location: None,
  }
}

pub(super) fn lower_enum_construct_expr(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let enum_def = items.get(1).and_then(|proto| resolve_enum_def_from_expr(proto, scope, compiled));
  let variant = items
    .get(2)
    .and_then(extract_tag_from_calcit)
    .unwrap_or_else(|| EdnTag(Arc::from("")));
  let mut payloads: Vec<TypedExpr> = items.iter().skip(3).map(|e| lower_expr(e, scope, compiled)).collect();
  let variant_index = enum_def.as_ref().and_then(|e| e.variants().iter().position(|v| v.tag == variant));
  let ty = match &enum_def {
    Some(def) => {
      let inferred = infer_enum_construct_type(def, &variant, &payloads);
      coerce_enum_construct_payloads(def, &variant, &inferred, &mut payloads);
      inferred
    }
    None => DYNAMIC_TYPE.clone(),
  };
  TypedExpr {
    ty,
    kind: TypedExprKind::EnumConstruct {
      enum_def,
      variant,
      variant_index,
      payloads,
    },
    location: None,
  }
}

pub(super) fn lower_direct_enum_def_call(
  enum_def: &Arc<CalcitEnumDef>,
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let variant = items
    .get(1)
    .and_then(extract_tag_from_calcit)
    .unwrap_or_else(|| EdnTag(Arc::from("")));
  let mut payloads: Vec<TypedExpr> = items.iter().skip(2).map(|e| lower_expr(e, scope, compiled)).collect();
  let variant_index = enum_def.variants().iter().position(|v| v.tag == variant);
  let ty = infer_enum_construct_type(enum_def, &variant, &payloads);
  coerce_enum_construct_payloads(enum_def, &variant, &ty, &mut payloads);
  TypedExpr {
    ty,
    kind: TypedExprKind::EnumConstruct {
      enum_def: Some(enum_def.clone()),
      variant,
      variant_index,
      payloads,
    },
    location: None,
  }
}

pub(super) fn lower_match_expr(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let scrutinee = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
    ty: DYNAMIC_TYPE.clone(),
    kind: TypedExprKind::Literal(TypedLiteral::Nil),
    location: None,
  });

  // Preprocessed `match` has two shapes:
  // 1. Indexed table: `(match scrutinee EnumDef [branch0 branch1 ...])` where absent slots are `nil`.
  // 2. Pair list: `(match scrutinee (pat0 body0) (pat1 body1) ...)`.
  let (enum_def, raw_branches): (Option<Arc<CalcitEnumDef>>, Vec<&Calcit>) = if let Some(Calcit::EnumDef(def)) = items.get(2) {
    let branches = match items.get(3) {
      Some(Calcit::List(table)) => table.iter().filter(|b| !matches!(b, Calcit::Nil)).collect(),
      _ => vec![],
    };
    (Some(def.clone()), branches)
  } else {
    let inferred_enum = resolve_enum_def_from_type(&scrutinee.ty);
    (inferred_enum, items.iter().skip(2).collect())
  };

  let generic_bindings = extract_enum_generic_bindings(&scrutinee.ty, enum_def.as_deref());
  let mut arms = Vec::with_capacity(raw_branches.len());

  for branch in raw_branches {
    let Calcit::List(pair) = branch else {
      continue;
    };
    let (Some(raw_pat), Some(raw_body)) = (pair.first(), pair.get(1)) else {
      continue;
    };
    let saved = scope.clone();
    let pattern = match raw_pat {
      Calcit::Symbol { sym, .. } if sym.as_ref() == "_" => TypedMatchPattern::Wildcard,
      Calcit::List(pat_xs) => {
        let tag = pat_xs
          .first()
          .and_then(extract_tag_from_calcit)
          .unwrap_or_else(|| EdnTag(Arc::from("")));
        let variant_index = enum_def.as_ref().and_then(|e| e.variants().iter().position(|v| v.tag == tag));
        let variant_payloads = enum_def
          .as_ref()
          .and_then(|e| {
            e.find_variant_by_name(tag.ref_str()).or_else(|| {
              if e.definition_ref().map(|r| r.as_ref()) == Some("calcit.core/AnonymousEnum") && e.variants().len() == 1 {
                e.variants().first().filter(|v| v.arity() == pat_xs.len().saturating_sub(1))
              } else {
                None
              }
            })
          })
          .map(|v| v.payload_types());
        let adhoc_hom_payload = enum_def.as_ref().and_then(|e| {
          if e.definition_ref().map(|r| r.as_ref()) == Some("calcit.core/AnonymousEnum") && e.variants().len() == 1 {
            let hom = infer_homogeneous_type(e.variants()[0].payload_types().iter());
            (!is_dynamic_expr_type(&hom) && !matches!(hom.as_ref(), CalcitTypeAnnotation::Never)).then_some(hom)
          } else {
            None
          }
        });
        let mut bindings = Vec::new();
        for (bind_idx, binding) in pat_xs.iter().skip(1).enumerate() {
          if let Calcit::Local(local) = binding {
            let local_ty = normalize_lexical_type_vars(&local.type_info);
            let ty = if !matches!(local_ty.as_ref(), CalcitTypeAnnotation::Dynamic) && !is_dynamic_expr_type(&local_ty) {
              local_ty
            } else {
              let inferred = variant_payloads
                .and_then(|tys| tys.get(bind_idx).cloned())
                .map(|t| normalize_lexical_type_vars(&t.substitute_type_vars(&generic_bindings)))
                .or_else(|| adhoc_hom_payload.clone())
                .unwrap_or_else(|| DYNAMIC_TYPE.clone());
              scope.insert((Arc::from(format!("#override:{}", local.sym)), local.idx), inferred.clone());
              inferred
            };
            scope.insert((local.sym.clone(), local.idx), ty.clone());
            bindings.push(TypedParam {
              sym: local.sym.clone(),
              idx: local.idx,
              ty,
            });
          }
        }
        TypedMatchPattern::Variant {
          tag,
          variant_index,
          bindings,
        }
      }
      _ => TypedMatchPattern::Wildcard,
    };
    let body = lower_expr(raw_body, scope, compiled);
    *scope = saved;
    arms.push(TypedMatchArm { pattern, body });
  }

  let ty = if arms.is_empty() {
    Arc::new(CalcitTypeAnnotation::Unit)
  } else {
    let mut iter = arms.iter().map(|arm| &arm.body.ty);
    let mut acc = iter.next().expect("checked non-empty").clone();
    for next_ty in iter {
      acc = merge_branch_never_type_args(&acc, next_ty);
    }
    acc
  };

  TypedExpr {
    ty,
    kind: TypedExprKind::Match {
      scrutinee: Box::new(scrutinee),
      enum_def,
      arms,
    },
    location: None,
  }
}

pub(super) fn lower_trait_call_expr(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let trait_ref = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
    ty: DYNAMIC_TYPE.clone(),
    kind: TypedExprKind::Literal(TypedLiteral::Nil),
    location: None,
  });
  let method = items
    .get(2)
    .and_then(extract_tag_from_calcit)
    .unwrap_or_else(|| EdnTag(Arc::from("")));
  let mut receiver = items.get(3).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
    ty: DYNAMIC_TYPE.clone(),
    kind: TypedExprKind::Literal(TypedLiteral::Nil),
    location: None,
  });
  let raw_extra: Vec<&Calcit> = items.iter().skip(4).collect();
  let mut args: Vec<TypedExpr> = raw_extra.iter().map(|e| lower_expr(e, scope, compiled)).collect();
  if method.ref_str() == "map"
    && args.len() == 1
    && receiver.ty.resolve_to_fn().is_some()
    && let Some(raw_recv) = items.get(3)
    && let Some(g_sig) = args[0].ty.resolve_to_fn()
  {
    specialize_fn_map_left_callback(raw_recv, &mut receiver, &g_sig, None, scope, compiled);
  }
  specialize_method_hof_callbacks(&receiver.ty, method.ref_str(), &raw_extra, &mut args, scope, compiled);
  let trait_def = items
    .get(1)
    .and_then(|e| resolve_trait_def_from_expr(e, compiled))
    .or_else(|| match trait_ref.ty.as_ref() {
      CalcitTypeAnnotation::DynTrait(t) => Some(t.clone()),
      CalcitTypeAnnotation::TraitSet(ts) if ts.len() == 1 => Some(ts[0].clone()),
      _ => None,
    });
  let ty = trait_def
    .as_ref()
    .and_then(|t| lookup_trait_method_return_type_with_args(t, method.ref_str(), &receiver.ty, &args))
    .filter(|t| !is_dynamic_expr_type(t))
    .or_else(|| resolve_method_return_type_with_args(&receiver.ty, method.ref_str(), &args))
    .unwrap_or_else(|| DYNAMIC_TYPE.clone());
  TypedExpr {
    ty,
    kind: TypedExprKind::TraitCall {
      trait_def,
      trait_ref: Box::new(trait_ref),
      method,
      receiver: Box::new(receiver),
      args,
    },
    location: None,
  }
}

pub(super) fn lower_dyn_box_expr(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let value = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
    ty: DYNAMIC_TYPE.clone(),
    kind: TypedExprKind::Literal(TypedLiteral::Nil),
    location: None,
  });
  let Some(trait_def) = items.get(2).and_then(|e| resolve_trait_def_from_expr(e, compiled)) else {
    return TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::Opaque(Calcit::List(Arc::new(items.clone()))),
      location: None,
    };
  };
  TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::DynTrait(trait_def.clone())),
    kind: TypedExprKind::DynBox {
      value: Box::new(value),
      trait_def,
    },
    location: None,
  }
}

pub(super) fn lower_any_box_expr(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let value = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
    ty: DYNAMIC_TYPE.clone(),
    kind: TypedExprKind::Literal(TypedLiteral::Nil),
    location: None,
  });
  let (type_key, type_hash) = if let Some(handle) = items.get(2).and_then(CompiledAnyTypeId::from_calcit_handle) {
    (handle.type_key.clone(), handle.type_hash)
  } else if let Ok(key) = canonical_type_key(&value.ty, None) {
    let hash = canonical_type_hash(&key);
    (Arc::from(key), hash)
  } else {
    (Arc::from(""), 0)
  };
  TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::Any),
    kind: TypedExprKind::AnyBox {
      value: Box::new(value),
      type_key,
      type_hash,
    },
    location: None,
  }
}

pub(super) fn lower_any_downcast_expr(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let boxed = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::Any),
    kind: TypedExprKind::Literal(TypedLiteral::Nil),
    location: None,
  });
  let mut target_ty = items
    .get(2)
    .map(|form| {
      let parsed = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(form, &[]);
      CalcitTypeAnnotation::normalize_any_downcast_target(&parsed)
    })
    .unwrap_or_else(|| DYNAMIC_TYPE.clone());
  if let Some(raw_form) = items.get(2) {
    let mut local_types: HashMap<String, Arc<CalcitTypeAnnotation>> = HashMap::new();
    for ((sym, _), bound_ty) in scope.iter() {
      if !raw_type_form_mentions_unqualified_sym(raw_form, sym) {
        continue;
      }
      match bound_ty.as_ref() {
        CalcitTypeAnnotation::StructDef(s) => {
          local_types.insert(sym.to_string(), Arc::new(CalcitTypeAnnotation::struct_type(s.clone())));
        }
        CalcitTypeAnnotation::EnumDef(e) => {
          local_types.insert(sym.to_string(), Arc::new(CalcitTypeAnnotation::enum_type(e.clone())));
        }
        _ => {}
      }
    }
    if !local_types.is_empty() {
      let cur_ns = CURRENT_LOWERING_NS.with(|slot| slot.borrow().clone());
      target_ty = crate::calcit::type_refs::map_type_references(target_ty, &|ref_name, ref_args| {
        if ref_args.is_empty() {
          let trimmed = ref_name.trim_start_matches('\'');
          let candidate = trimmed
            .rsplit_once('/')
            .and_then(|(ns_part, def_part)| (ns_part == cur_ns.as_ref()).then_some(def_part))
            .unwrap_or(trimmed);
          if let Some(local_ty) = local_types.get(candidate) {
            return local_ty.clone();
          }
        }
        Arc::new(CalcitTypeAnnotation::TypeRef(ref_name.clone(), ref_args))
      });
    }
  }
  let (type_key, type_hash) = if let Some(handle) = items.get(3).and_then(CompiledAnyTypeId::from_calcit_handle) {
    (handle.type_key.clone(), handle.type_hash)
  } else if let Ok(key) = canonical_type_key(&target_ty, None) {
    let hash = canonical_type_hash(&key);
    (Arc::from(key), hash)
  } else {
    (Arc::from(""), 0)
  };
  let ty = core_option_type(target_ty.clone());
  TypedExpr {
    ty,
    kind: TypedExprKind::AnyDowncast {
      boxed: Box::new(boxed),
      target_ty,
      type_key,
      type_hash,
    },
    location: None,
  }
}

fn raw_type_form_mentions_unqualified_sym(form: &Calcit, target_sym: &str) -> bool {
  match form {
    Calcit::Local(loc) => loc.sym.as_ref() == target_sym,
    Calcit::Symbol { sym, .. } => {
      let clean = sym.trim_start_matches('\'');
      !clean.contains('/') && clean == target_sym
    }
    Calcit::List(items) => items.iter().any(|item| raw_type_form_mentions_unqualified_sym(item, target_sym)),
    Calcit::Enum(enum_val) => enum_val
      .extra
      .iter()
      .any(|item| raw_type_form_mentions_unqualified_sym(item, target_sym)),
    _ => false,
  }
}

pub(super) fn core_option_type(inner: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  CalcitTypeAnnotation::core_option_type(inner)
}

pub(super) fn core_result_type(ok_ty: Arc<CalcitTypeAnnotation>, err_ty: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/Result"),
    Arc::new(vec![ok_ty, err_ty]),
  ))
}

fn wrap_discarded_branch_in_unit(branch: &mut TypedExpr) {
  if matches!(branch.ty.as_ref(), CalcitTypeAnnotation::Never | CalcitTypeAnnotation::Unit) {
    return;
  }
  let unit_ty = Arc::new(CalcitTypeAnnotation::Unit);
  let taken = std::mem::replace(
    branch,
    TypedExpr {
      ty: unit_ty.clone(),
      kind: TypedExprKind::Literal(TypedLiteral::Unit),
      location: None,
    },
  );
  *branch = TypedExpr {
    ty: unit_ty.clone(),
    kind: TypedExprKind::Do(vec![
      taken,
      TypedExpr {
        ty: unit_ty,
        kind: TypedExprKind::Literal(TypedLiteral::Unit),
        location: None,
      },
    ]),
    location: None,
  };
}

fn coerce_discarded_statement_expr(expr: &mut TypedExpr) {
  match &mut expr.kind {
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => {
      coerce_discarded_statement_expr(then_branch);
      coerce_discarded_statement_expr(else_branch);
      let branches_heterogeneous = is_dynamic_expr_type(&expr.ty)
        || (!matches!(then_branch.ty.as_ref(), CalcitTypeAnnotation::Never)
          && !matches!(else_branch.ty.as_ref(), CalcitTypeAnnotation::Never)
          && then_branch.ty != else_branch.ty);
      if branches_heterogeneous {
        wrap_discarded_branch_in_unit(then_branch);
        wrap_discarded_branch_in_unit(else_branch);
      }
      expr.ty = match (
        matches!(then_branch.ty.as_ref(), CalcitTypeAnnotation::Never),
        matches!(else_branch.ty.as_ref(), CalcitTypeAnnotation::Never),
      ) {
        (true, true) => Arc::new(CalcitTypeAnnotation::Never),
        (true, false) => else_branch.ty.clone(),
        (false, true) => then_branch.ty.clone(),
        (false, false) => then_branch.ty.clone(),
      };
    }
    TypedExprKind::Match { arms, .. } => {
      for arm in arms.iter_mut() {
        coerce_discarded_statement_expr(&mut arm.body);
      }
      if arms.is_empty() {
        return;
      }
      let mut first_non_never: Option<&Arc<CalcitTypeAnnotation>> = None;
      let mut mismatch = is_dynamic_expr_type(&expr.ty);
      for arm in arms.iter() {
        if !matches!(arm.body.ty.as_ref(), CalcitTypeAnnotation::Never) {
          if let Some(prev) = first_non_never {
            if prev != &arm.body.ty {
              mismatch = true;
            }
          } else {
            first_non_never = Some(&arm.body.ty);
          }
        }
      }
      if mismatch {
        for arm in arms.iter_mut() {
          wrap_discarded_branch_in_unit(&mut arm.body);
        }
        expr.ty = if arms.iter().all(|a| matches!(a.body.ty.as_ref(), CalcitTypeAnnotation::Never)) {
          Arc::new(CalcitTypeAnnotation::Never)
        } else {
          Arc::new(CalcitTypeAnnotation::Unit)
        };
      } else {
        expr.ty = first_non_never.cloned().unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
      }
    }
    TypedExprKind::Let { body, .. } | TypedExprKind::Do(body) => {
      coerce_non_tail_statements_to_unit(body);
      if let Some(tail) = body.last_mut() {
        coerce_discarded_statement_expr(tail);
        expr.ty = tail.ty.clone();
      }
    }
    _ => {}
  }
}

pub(super) fn coerce_non_tail_statements_to_unit(stmts: &mut [TypedExpr]) {
  if stmts.len() >= 2 {
    let non_tail_len = stmts.len() - 1;
    for stmt in &mut stmts[..non_tail_len] {
      coerce_discarded_statement_expr(stmt);
    }
  }
}

pub(super) fn coerce_expr_to_expected_type(expr: &mut TypedExpr, expected: &Arc<CalcitTypeAnnotation>) {
  let expanded = CalcitTypeAnnotation::expand_schema_alias(expected);
  match &mut expr.kind {
    TypedExprKind::Let { body, .. } => {
      if let Some(tail) = body.last_mut() {
        coerce_expr_to_expected_type(tail, expected);
        if matches!(expr.ty.as_ref(), CalcitTypeAnnotation::Dynamic)
          || (!matches!(tail.ty.as_ref(), CalcitTypeAnnotation::Dynamic) && tail.ty.as_ref().is_proven_for(expected.as_ref()))
        {
          expr.ty = tail.ty.clone();
        }
      }
      return;
    }
    TypedExprKind::Do(items) => {
      if let Some(tail) = items.last_mut() {
        coerce_expr_to_expected_type(tail, expected);
        if matches!(expr.ty.as_ref(), CalcitTypeAnnotation::Dynamic)
          || (!matches!(tail.ty.as_ref(), CalcitTypeAnnotation::Dynamic) && tail.ty.as_ref().is_proven_for(expected.as_ref()))
        {
          expr.ty = tail.ty.clone();
        }
      }
      return;
    }
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => {
      coerce_expr_to_expected_type(then_branch, expected);
      coerce_expr_to_expected_type(else_branch, expected);
      let then_ok = matches!(then_branch.ty.as_ref(), CalcitTypeAnnotation::Never)
        || (!is_dynamic_expr_type(&then_branch.ty) && then_branch.ty.as_ref().is_proven_for(expected.as_ref()));
      let else_ok = matches!(else_branch.ty.as_ref(), CalcitTypeAnnotation::Never)
        || (!is_dynamic_expr_type(&else_branch.ty) && else_branch.ty.as_ref().is_proven_for(expected.as_ref()));
      if then_ok && else_ok {
        if then_branch.ty == else_branch.ty {
          expr.ty = then_branch.ty.clone();
        } else if is_dynamic_expr_type(&expr.ty)
          || matches!(expanded.as_ref(), CalcitTypeAnnotation::Tuple(_))
          || !expr.ty.as_ref().is_proven_for(expected.as_ref())
          || (!matches!(then_branch.ty.as_ref(), CalcitTypeAnnotation::Never)
            && !then_branch.ty.as_ref().is_proven_for(expr.ty.as_ref()))
          || (!matches!(else_branch.ty.as_ref(), CalcitTypeAnnotation::Never)
            && !else_branch.ty.as_ref().is_proven_for(expr.ty.as_ref()))
        {
          expr.ty = expected.clone();
        }
      }
      return;
    }
    TypedExprKind::Match { arms, .. } => {
      for arm in arms.iter_mut() {
        coerce_expr_to_expected_type(&mut arm.body, expected);
      }
      let all_ok = !arms.is_empty()
        && arms.iter().all(|arm| {
          matches!(arm.body.ty.as_ref(), CalcitTypeAnnotation::Never)
            || (!is_dynamic_expr_type(&arm.body.ty) && arm.body.ty.as_ref().is_proven_for(expected.as_ref()))
        });
      if all_ok
        && (is_dynamic_expr_type(&expr.ty)
          || matches!(expanded.as_ref(), CalcitTypeAnnotation::Tuple(_))
          || !expr.ty.as_ref().is_proven_for(expected.as_ref())
          || arms.iter().any(|arm| {
            !matches!(arm.body.ty.as_ref(), CalcitTypeAnnotation::Never) && !arm.body.ty.as_ref().is_proven_for(expr.ty.as_ref())
          }))
      {
        expr.ty = expected.clone();
      }
      return;
    }
    _ => {}
  }
  match expanded.as_ref() {
    CalcitTypeAnnotation::Tuple(slots) => match &mut expr.kind {
      TypedExprKind::ListLiteral { elements, .. } if elements.len() == slots.len() => {
        for (el, slot) in elements.iter_mut().zip(slots.iter()) {
          coerce_expr_to_expected_type(el, slot);
        }
        let taken = std::mem::take(elements);
        expr.kind = TypedExprKind::TupleLiteral { elements: taken };
        expr.ty = expected.clone();
      }
      TypedExprKind::TupleLiteral { elements } if elements.len() == slots.len() => {
        for (el, slot) in elements.iter_mut().zip(slots.iter()) {
          coerce_expr_to_expected_type(el, slot);
        }
        expr.ty = expected.clone();
      }
      _ => {}
    },
    CalcitTypeAnnotation::List(elem_expected) => {
      if let TypedExprKind::ListLiteral { elem_ty, elements } = &mut expr.kind
        && !is_dynamic_expr_type(elem_expected)
        && !elem_expected.contains_type_var()
      {
        for el in elements.iter_mut() {
          coerce_expr_to_expected_type(el, elem_expected);
        }
        *elem_ty = elem_expected.clone();
        expr.ty = expected.clone();
      }
    }
    CalcitTypeAnnotation::Set(elem_expected) => {
      if let TypedExprKind::SetLiteral { elem_ty, elements } = &mut expr.kind
        && !is_dynamic_expr_type(elem_expected)
        && !elem_expected.contains_type_var()
      {
        for el in elements.iter_mut() {
          coerce_expr_to_expected_type(el, elem_expected);
        }
        *elem_ty = elem_expected.clone();
        expr.ty = expected.clone();
      }
    }
    CalcitTypeAnnotation::Map(k_expected, v_expected) => match &mut expr.kind {
      TypedExprKind::MapLiteral { key_ty, val_ty, entries }
        if !is_dynamic_expr_type(k_expected)
          && !is_dynamic_expr_type(v_expected)
          && !k_expected.contains_type_var()
          && !v_expected.contains_type_var() =>
      {
        for (k, v) in entries.iter_mut() {
          coerce_expr_to_expected_type(k, k_expected);
          coerce_expr_to_expected_type(v, v_expected);
        }
        *key_ty = k_expected.clone();
        *val_ty = v_expected.clone();
        expr.ty = expected.clone();
      }
      TypedExprKind::CallMethod { receiver, method, args } if method.as_ref() == "merge" && args.len() == 1 => {
        coerce_expr_to_expected_type(receiver, expected);
        coerce_expr_to_expected_type(&mut args[0], expected);
        if !is_dynamic_expr_type(&receiver.ty)
          && !is_dynamic_expr_type(&args[0].ty)
          && receiver.ty.as_ref().is_proven_for(expected.as_ref())
          && args[0].ty.as_ref().is_proven_for(expected.as_ref())
        {
          expr.ty = expected.clone();
        }
      }
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeMerge,
        args,
      } if args.len() == 2 => {
        coerce_expr_to_expected_type(&mut args[0], expected);
        coerce_expr_to_expected_type(&mut args[1], expected);
        if !is_dynamic_expr_type(&args[0].ty)
          && !is_dynamic_expr_type(&args[1].ty)
          && args[0].ty.as_ref().is_proven_for(expected.as_ref())
          && args[1].ty.as_ref().is_proven_for(expected.as_ref())
        {
          expr.ty = expected.clone();
        }
      }
      TypedExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } if callee_ns.as_ref() == CORE_NS && matches!(callee_def.as_ref(), "merge" | "&merge") && args.len() == 2 => {
        coerce_expr_to_expected_type(&mut args[0], expected);
        coerce_expr_to_expected_type(&mut args[1], expected);
        if !is_dynamic_expr_type(&args[0].ty)
          && !is_dynamic_expr_type(&args[1].ty)
          && args[0].ty.as_ref().is_proven_for(expected.as_ref())
          && args[1].ty.as_ref().is_proven_for(expected.as_ref())
        {
          expr.ty = expected.clone();
        }
      }
      _ => {}
    },
    CalcitTypeAnnotation::Numeric(refinement) => {
      if let TypedExprKind::Literal(TypedLiteral::Number(n)) = &expr.kind
        && refinement.accepts(*n)
      {
        expr.ty = expected.clone();
      }
    }
    _ => {
      // Propagate expected generic type arguments into nominal enum/struct constructors
      // (e.g. `(Some ([] 1 2))` or `(Box ([] 1 2))` expecting `(Option CoordKey)`).
      if !is_dynamic_expr_type(expected) && !expected.contains_type_var() {
        let exp_type_args: Option<&[Arc<CalcitTypeAnnotation>]> = match expanded.as_ref() {
          CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => {
            Some(args.as_slice())
          }
          _ => None,
        };
        match &mut expr.kind {
          TypedExprKind::EnumConstruct {
            enum_def: Some(def),
            variant,
            payloads,
            ..
          } if !payloads.is_empty() => {
            if let Some((exp_enum, _)) = expanded.resolve_to_enum_with_ref()
              && def.same_nominal_definition(&exp_enum)
              && let Some(exp_args) = exp_type_args
              && exp_args.len() == def.generics().len()
              && let Some(var_def) = def.variants().iter().find(|v| v.tag == *variant)
              && var_def.payload_types().len() == payloads.len()
            {
              let bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> =
                def.generics().iter().cloned().zip(exp_args.iter().cloned()).collect();
              let enum_owner_ns = def.definition_ref().and_then(|r| r.rsplit_once('/').map(|(n, _)| n));
              let mut all_payloads_ok = true;
              for (payload, raw_tmpl) in payloads.iter_mut().zip(var_def.payload_types().iter()) {
                let qual_tmpl = match enum_owner_ns {
                  Some(ns) => qualify_schema_type_refs_in_ns(raw_tmpl, ns),
                  None => raw_tmpl.clone(),
                };
                let expected_payload = qual_tmpl.substitute_type_vars(&bindings);
                coerce_expr_to_expected_type(payload, &expected_payload);
                if is_dynamic_expr_type(&payload.ty) || !payload.ty.as_ref().is_proven_for(expected_payload.as_ref()) {
                  all_payloads_ok = false;
                }
              }
              if all_payloads_ok && !type_has_empty_never_slot(expected) {
                expr.ty = expected.clone();
              }
            }
          }
          TypedExprKind::StructConstruct {
            struct_def: Some(def),
            fields,
          } if !fields.is_empty() => {
            if let Some((exp_struct, _)) = expanded.resolve_to_struct_with_ref()
              && def.same_nominal_definition(&exp_struct)
              && let Some(exp_args) = exp_type_args
              && exp_args.len() == def.generics.len()
            {
              let bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> =
                def.generics.iter().cloned().zip(exp_args.iter().cloned()).collect();
              let struct_owner_ns = def.definition_ref.as_deref().and_then(|r| r.rsplit_once('/').map(|(n, _)| n));
              let mut all_fields_ok = true;
              for (field_name, field_expr) in fields.iter_mut() {
                if let Some(idx) = def.fields.iter().position(|f| f == field_name)
                  && let Some(raw_tmpl) = def.field_types.get(idx)
                {
                  let qual_tmpl = match struct_owner_ns {
                    Some(ns) => qualify_schema_type_refs_in_ns(raw_tmpl, ns),
                    None => raw_tmpl.clone(),
                  };
                  let expected_field = qual_tmpl.substitute_type_vars(&bindings);
                  coerce_expr_to_expected_type(field_expr, &expected_field);
                  if is_dynamic_expr_type(&field_expr.ty) || !field_expr.ty.as_ref().is_proven_for(expected_field.as_ref()) {
                    all_fields_ok = false;
                  }
                }
              }
              if all_fields_ok && !type_has_empty_never_slot(expected) {
                expr.ty = expected.clone();
              }
            }
          }
          _ => {}
        }
      }
      if type_has_empty_never_slot(&expr.ty)
        && !is_dynamic_expr_type(expected)
        && !expected.contains_type_var()
        && !type_has_empty_never_slot(expected)
        && expr.ty.as_ref().is_proven_for(expected.as_ref())
      {
        expr.ty = expected.clone();
      }
      if matches!(&expr.kind, TypedExprKind::MapLiteral { entries, .. } if !entries.is_empty()) {
        // Preserve the named union: expanding its schema can yield the
        // `UnionDef` constructor type rather than its value members.
        try_coerce_map_literal_to_union(expr, expected);
        if expected != &expanded {
          try_coerce_map_literal_to_union(expr, &expanded);
        }
      }
    }
  }
}

fn coerced_trial_expr_is_sound(expr: &TypedExpr, expected: &CalcitTypeAnnotation) -> bool {
  if is_dynamic_expr_type(&expr.ty) || !expr.ty.as_ref().is_proven_for(expected) {
    return false;
  }
  match &expr.kind {
    TypedExprKind::ListLiteral { elem_ty, elements } | TypedExprKind::SetLiteral { elem_ty, elements } => {
      elements.iter().all(|el| coerced_trial_expr_is_sound(el, elem_ty.as_ref()))
    }
    TypedExprKind::MapLiteral { key_ty, val_ty, entries } => entries
      .iter()
      .all(|(k, v)| coerced_trial_expr_is_sound(k, key_ty.as_ref()) && coerced_trial_expr_is_sound(v, val_ty.as_ref())),
    TypedExprKind::TupleLiteral { elements } => {
      let exp = CalcitTypeAnnotation::expand_schema_alias(&expr.ty);
      match exp.as_ref() {
        CalcitTypeAnnotation::Tuple(slots) => {
          elements.len() == slots.len()
            && elements
              .iter()
              .zip(slots.iter())
              .all(|(el, slot)| coerced_trial_expr_is_sound(el, slot.as_ref()))
        }
        CalcitTypeAnnotation::List(elem_ty) => elements.iter().all(|el| coerced_trial_expr_is_sound(el, elem_ty.as_ref())),
        _ => true,
      }
    }
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => coerced_trial_expr_is_sound(then_branch, expected) && coerced_trial_expr_is_sound(else_branch, expected),
    TypedExprKind::Let { body, .. } | TypedExprKind::Do(body) => {
      body.last().is_none_or(|tail| coerced_trial_expr_is_sound(tail, expected))
    }
    TypedExprKind::Match { arms, .. } => arms.iter().all(|arm| coerced_trial_expr_is_sound(&arm.body, expected)),
    _ => true,
  }
}

#[inline(never)]
pub(super) fn try_coerce_map_literal_to_union(expr: &mut TypedExpr, expanded: &Arc<CalcitTypeAnnotation>) {
  let union_def = expanded.resolve_to_union().or_else(|| match expanded.as_ref() {
    CalcitTypeAnnotation::Custom(c) => match c.as_ref() {
      Calcit::UnionDef(u) => Some(u.clone()),
      _ => None,
    },
    _ => None,
  });
  let Some(u) = union_def else {
    return;
  };
  let declaring_ns = u.definition_ref().and_then(|r| r.rsplit_once('/').map(|(ns, _)| ns));
  let mut map_members: Vec<Arc<CalcitTypeAnnotation>> = Vec::new();
  for m in u.members() {
    let m = if let Some(ns) = declaring_ns {
      qualify_schema_type_refs_in_ns(&m, ns)
    } else {
      m
    };
    let exp_m = CalcitTypeAnnotation::expand_schema_alias(&m);
    if matches!(exp_m.as_ref(), CalcitTypeAnnotation::Map(_, _)) && !map_members.iter().any(|existing| existing == &m) {
      map_members.push(m);
    }
  }
  if map_members.len() == 1 {
    let target_map = map_members.pop().expect("checked len 1");
    let mut trial = Box::new(expr.clone());
    coerce_expr_to_expected_type(&mut trial, &target_map);
    if coerced_trial_expr_is_sound(&trial, target_map.as_ref()) {
      *expr = *trial;
    }
  }
}

pub(super) fn infer_map_val_type(entries: &[(TypedExpr, TypedExpr)], key_ty: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  let val_ty = infer_homogeneous_type(entries.iter().map(|(_, v)| &v.ty));
  if matches!(val_ty.as_ref(), CalcitTypeAnnotation::Dynamic)
    && !entries.is_empty()
    && !is_dynamic_expr_type(key_ty)
    && entries.iter().all(|(_, v)| !is_dynamic_expr_type(&v.ty))
  {
    let mut member_forms: Vec<Calcit> = Vec::new();
    for (_, v) in entries {
      extend_branch_join_member_forms(&v.ty, &mut member_forms);
    }
    if member_forms.len() >= 2 {
      let union_def = crate::calcit::CalcitUnionDef::new(EdnTag::new("BranchJoin"), member_forms);
      let reparsed = union_def.members();
      let all_entries_preserved = entries.iter().all(|(_, v)| {
        if matches!(v.ty.as_ref(), CalcitTypeAnnotation::Never) {
          return true;
        }
        if let CalcitTypeAnnotation::Custom(c) = v.ty.as_ref()
          && let Calcit::UnionDef(inner_u) = c.as_ref()
        {
          let decl_ns = inner_u.definition_ref().and_then(|r| r.rsplit_once('/').map(|(n, _)| n));
          return inner_u.members().iter().all(|im| {
            let qm = if let Some(ns) = decl_ns {
              qualify_schema_type_refs_in_ns(im, ns)
            } else {
              im.clone()
            };
            reparsed.iter().any(|m| qm.as_ref().is_proven_for(m.as_ref()))
          });
        }
        reparsed.iter().any(|m| v.ty.as_ref().is_proven_for(m.as_ref()))
      });
      if all_entries_preserved {
        return Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::UnionDef(Arc::new(union_def)))));
      }
    }
  }
  val_ty
}

pub(super) fn infer_homogeneous_type<'a>(tys: impl Iterator<Item = &'a Arc<CalcitTypeAnnotation>>) -> Arc<CalcitTypeAnnotation> {
  let mut inferred: Option<Arc<CalcitTypeAnnotation>> = None;
  for ty in tys {
    if matches!(ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
      return DYNAMIC_TYPE.clone();
    }
    if matches!(ty.as_ref(), CalcitTypeAnnotation::Never) {
      continue;
    }
    match &inferred {
      None => inferred = Some(ty.clone()),
      Some(current) if current == ty => {}
      Some(current)
        if !matches!(current.as_ref(), CalcitTypeAnnotation::TypeVar(_))
          && !matches!(ty.as_ref(), CalcitTypeAnnotation::TypeVar(_))
          && current.as_ref().is_proven_for(ty.as_ref())
          && ty.as_ref().is_proven_for(current.as_ref()) => {}
      Some(current)
        if !is_dynamic_expr_type(current)
          && !is_dynamic_expr_type(ty)
          && !matches!(current.as_ref(), CalcitTypeAnnotation::TypeVar(_))
          && !matches!(ty.as_ref(), CalcitTypeAnnotation::TypeVar(_))
          && (!ty.contains_type_var() || type_has_empty_never_slot(current))
          && current.as_ref().is_proven_for(ty.as_ref()) =>
      {
        inferred = Some(ty.clone());
      }
      Some(current)
        if !is_dynamic_expr_type(current)
          && !is_dynamic_expr_type(ty)
          && !matches!(current.as_ref(), CalcitTypeAnnotation::TypeVar(_))
          && !matches!(ty.as_ref(), CalcitTypeAnnotation::TypeVar(_))
          && (!current.contains_type_var() || type_has_empty_never_slot(ty))
          && ty.as_ref().is_proven_for(current.as_ref()) => {}
      Some(current) => {
        if matches!(current.as_ref(), CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_))
          && matches!(ty.as_ref(), CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_))
        {
          inferred = Some(Arc::new(CalcitTypeAnnotation::Number));
        } else if matches!(current.as_ref(), CalcitTypeAnnotation::StructDef(_))
          && matches!(ty.as_ref(), CalcitTypeAnnotation::StructDef(_))
        {
          inferred = Some(Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("struct-def")))));
        } else if matches!(current.as_ref(), CalcitTypeAnnotation::EnumDef(_))
          && matches!(ty.as_ref(), CalcitTypeAnnotation::EnumDef(_))
        {
          inferred = Some(Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("enum-def")))));
        } else if matches!(current.as_ref(), CalcitTypeAnnotation::TraitSet(_))
          && matches!(ty.as_ref(), CalcitTypeAnnotation::TraitSet(_))
        {
          inferred = Some(Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("trait")))));
        } else if is_closed_struct_family_member(current) && is_closed_struct_family_member(ty) {
          inferred = Some(Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Tag(EdnTag::new("struct"))))));
        } else if is_adhoc_anonymous_enum_type(current) && is_adhoc_anonymous_enum_type(ty) {
          inferred = Some(Arc::new(CalcitTypeAnnotation::enum_type(
            crate::calcit::internal_anonymous_enum_def(),
          )));
        } else if matches!(current.as_ref(), CalcitTypeAnnotation::Nil) && !is_dynamic_expr_type(ty) {
          inferred = Some(match ty.as_ref() {
            CalcitTypeAnnotation::Nullable(_) => ty.clone(),
            _ => Arc::new(CalcitTypeAnnotation::Nullable(ty.clone())),
          });
        } else if matches!(ty.as_ref(), CalcitTypeAnnotation::Nil) && !is_dynamic_expr_type(current) {
          inferred = Some(match current.as_ref() {
            CalcitTypeAnnotation::Nullable(_) => current.clone(),
            _ => Arc::new(CalcitTypeAnnotation::Nullable(current.clone())),
          });
        } else if let CalcitTypeAnnotation::Nullable(inner) = current.as_ref()
          && !is_dynamic_expr_type(inner)
          && !is_dynamic_expr_type(ty)
          && ty.as_ref().is_proven_for(inner.as_ref())
        {
          // Keep current Nullable(inner)
        } else if let CalcitTypeAnnotation::Nullable(inner) = ty.as_ref()
          && !is_dynamic_expr_type(inner)
          && !is_dynamic_expr_type(current)
          && current.as_ref().is_proven_for(inner.as_ref())
        {
          inferred = Some(ty.clone());
        } else if let (CalcitTypeAnnotation::Tuple(a_slots), CalcitTypeAnnotation::Tuple(b_slots)) = (current.as_ref(), ty.as_ref())
          && a_slots.len() == b_slots.len()
        {
          let mut joined_slots = Vec::with_capacity(a_slots.len());
          let mut ok = true;
          for (sa, sb) in a_slots.iter().zip(b_slots.iter()) {
            let j = infer_homogeneous_type([sa, sb].into_iter());
            if is_dynamic_expr_type(&j) {
              ok = false;
              break;
            }
            joined_slots.push(j);
          }
          if ok {
            inferred = Some(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(joined_slots))));
          } else {
            return DYNAMIC_TYPE.clone();
          }
        } else {
          return DYNAMIC_TYPE.clone();
        }
      }
    }
  }
  inferred.unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never))
}

fn is_closed_struct_family_member(ty: &Arc<CalcitTypeAnnotation>) -> bool {
  if matches!(ty.as_ref(), CalcitTypeAnnotation::Custom(inner) if matches!(inner.as_ref(), Calcit::Tag(t) if t.ref_str() == "struct")) {
    return true;
  }
  ty.resolve_to_struct().is_some() && !is_dynamic_expr_type(ty)
}

fn is_adhoc_anonymous_enum_type(ty: &Arc<CalcitTypeAnnotation>) -> bool {
  matches!(
    ty.as_ref(),
    CalcitTypeAnnotation::Enum(def, args) if args.is_empty() && def.definition_ref().map(|r| r.as_ref()) == Some("calcit.core/AnonymousEnum")
  )
}

fn resolve_struct_def_from_expr(
  expr: &Calcit,
  scope: &HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> Option<Arc<CalcitStructDef>> {
  match expr {
    Calcit::StructDef(def) => Some(def.clone()),
    Calcit::Import(import) => {
      if let Some(Calcit::StructDef(def)) = program::lookup_runtime_ready(&import.ns, &import.def) {
        return Some(def);
      }
      if let Some(def) = compiled.get(import.ns.as_ref()).and_then(|f| f.defs.get(import.def.as_ref())) {
        if let Calcit::List(items) = &def.preprocessed_code
          && let Some(resolved) = resolve_named_struct_def(&import.ns, &import.def, &def.schema, items)
        {
          return Some(resolved);
        }
        if let Calcit::StructDef(s) = &def.preprocessed_code {
          return Some(s.clone());
        }
      }
      lookup_import_type(import, compiled).resolve_to_struct().map(Arc::new)
    }
    Calcit::Local(local) => {
      let ty = if !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic) {
        &local.type_info
      } else {
        scope.get(&(local.sym.clone(), local.idx))?
      };
      match ty.as_ref() {
        CalcitTypeAnnotation::StructDef(def) | CalcitTypeAnnotation::Struct(def, _) => Some(def.clone()),
        _ => ty.resolve_to_struct().map(Arc::new),
      }
    }
    _ => None,
  }
}

fn resolve_enum_def_from_expr(
  expr: &Calcit,
  scope: &HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> Option<Arc<CalcitEnumDef>> {
  match expr {
    Calcit::EnumDef(def) => Some(def.clone()),
    Calcit::Import(import) => {
      if let Some(Calcit::EnumDef(def)) = program::lookup_runtime_ready(&import.ns, &import.def) {
        return Some(def);
      }
      if let Some(def) = compiled.get(import.ns.as_ref()).and_then(|f| f.defs.get(import.def.as_ref())) {
        if let Calcit::List(items) = &def.preprocessed_code
          && let Some(resolved) = resolve_named_enum_def(&import.ns, &import.def, &def.schema, items)
        {
          return Some(resolved);
        }
        if let Calcit::EnumDef(e) = &def.preprocessed_code {
          return Some(e.clone());
        }
      }
      lookup_import_type(import, compiled).resolve_to_enum().map(Arc::new)
    }
    Calcit::Local(local) => {
      let ty = if !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic) {
        &local.type_info
      } else {
        scope.get(&(local.sym.clone(), local.idx))?
      };
      resolve_enum_def_from_type(ty)
    }
    _ => None,
  }
}

pub(super) fn resolve_enum_def_from_type(ty: &CalcitTypeAnnotation) -> Option<Arc<CalcitEnumDef>> {
  match ty {
    CalcitTypeAnnotation::EnumDef(def) | CalcitTypeAnnotation::Enum(def, _) => Some(def.clone()),
    _ => ty.resolve_to_enum().map(Arc::new),
  }
}

pub(super) fn resolve_trait_def_from_expr(expr: &Calcit, compiled: &program::CompiledProgram) -> Option<Arc<CalcitTrait>> {
  match expr {
    Calcit::Trait(def) => Some(def.clone()),
    Calcit::Import(import) => {
      if let Some(Calcit::Trait(def)) = program::lookup_runtime_ready(&import.ns, &import.def) {
        return Some(def);
      }
      if let Some(def) = compiled.get(import.ns.as_ref()).and_then(|f| f.defs.get(import.def.as_ref())) {
        if let Calcit::Trait(t) = &def.preprocessed_code {
          return Some(t.clone());
        }
        if let Calcit::List(items) = &def.preprocessed_code
          && let Some(resolved) = resolve_named_trait_def(&import.ns, &import.def, &def.schema, items)
        {
          return Some(resolved);
        }
      }
      match lookup_import_type(import, compiled).as_ref() {
        CalcitTypeAnnotation::DynTrait(t) => Some(t.clone()),
        CalcitTypeAnnotation::TraitSet(ts) if ts.len() == 1 => Some(ts[0].clone()),
        CalcitTypeAnnotation::Custom(inner) => match inner.as_ref() {
          Calcit::Trait(t) => Some(t.clone()),
          _ => None,
        },
        _ => None,
      }
    }
    _ => None,
  }
}

fn coerce_struct_construct_fields(
  struct_def: &Arc<CalcitStructDef>,
  constructed_ty: &Arc<CalcitTypeAnnotation>,
  fields: &mut [(EdnTag, TypedExpr)],
) {
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  if !struct_def.generics.is_empty()
    && let CalcitTypeAnnotation::Struct(_, args) = constructed_ty.as_ref()
    && args.len() == struct_def.generics.len()
  {
    for (g, a) in struct_def.generics.iter().zip(args.iter()) {
      if !is_dynamic_expr_type(a) && !a.contains_type_var() && !type_has_empty_never_slot(a) {
        bindings.insert(g.clone(), a.clone());
      }
    }
  }
  let struct_owner_ns = struct_def
    .definition_ref
    .as_deref()
    .and_then(|r| r.rsplit_once('/').map(|(n, _)| n));
  for (field_tag, field_expr) in fields.iter_mut() {
    if let Some(idx) = struct_def.index_of(field_tag.ref_str())
      && let Some(raw_tmpl) = struct_def.field_types.get(idx)
    {
      let qual_tmpl = match struct_owner_ns {
        Some(ns) => qualify_schema_type_refs_in_ns(raw_tmpl, ns),
        None => raw_tmpl.clone(),
      };
      let expected_field = if bindings.is_empty() {
        qual_tmpl
      } else {
        qual_tmpl.substitute_type_vars(&bindings)
      };
      if !is_dynamic_expr_type(&expected_field) && !expected_field.contains_type_var() && !type_has_empty_never_slot(&expected_field) {
        coerce_expr_to_expected_type(field_expr, &expected_field);
      }
    }
  }
}

fn coerce_enum_construct_payloads(
  enum_def: &Arc<CalcitEnumDef>,
  variant: &EdnTag,
  constructed_ty: &Arc<CalcitTypeAnnotation>,
  payloads: &mut [TypedExpr],
) {
  let Some(var_def) = enum_def.find_variant_by_name(variant.ref_str()) else {
    return;
  };
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  if !enum_def.generics().is_empty()
    && let CalcitTypeAnnotation::Enum(_, args) = constructed_ty.as_ref()
    && args.len() == enum_def.generics().len()
  {
    for (g, a) in enum_def.generics().iter().zip(args.iter()) {
      if !is_dynamic_expr_type(a) && !a.contains_type_var() && !type_has_empty_never_slot(a) {
        bindings.insert(g.clone(), a.clone());
      }
    }
  }
  let enum_owner_ns = enum_def.definition_ref().and_then(|r| r.rsplit_once('/').map(|(n, _)| n));
  for (payload, raw_tmpl) in payloads.iter_mut().zip(var_def.payload_types().iter()) {
    let qual_tmpl = match enum_owner_ns {
      Some(ns) => qualify_schema_type_refs_in_ns(raw_tmpl, ns),
      None => raw_tmpl.clone(),
    };
    let expected_payload = if bindings.is_empty() {
      qual_tmpl
    } else {
      qual_tmpl.substitute_type_vars(&bindings)
    };
    if !is_dynamic_expr_type(&expected_payload)
      && !expected_payload.contains_type_var()
      && !type_has_empty_never_slot(&expected_payload)
    {
      coerce_expr_to_expected_type(payload, &expected_payload);
    }
  }
}

pub(super) fn infer_struct_construct_type(
  struct_def: &Arc<CalcitStructDef>,
  fields: &[(EdnTag, TypedExpr)],
) -> Arc<CalcitTypeAnnotation> {
  if struct_def.generics.is_empty() {
    return Arc::new(CalcitTypeAnnotation::struct_type(struct_def.clone()));
  }
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  let mut dynamic_generics: HashSet<Arc<str>> = HashSet::new();
  for (field_tag, expr) in fields {
    if let Some(idx) = struct_def.index_of(field_tag.ref_str())
      && let Some(expected_ty) = struct_def.field_types.get(idx)
    {
      if expr.ty.contains_dynamic() {
        collect_type_var_names_in_template(expected_ty, &mut dynamic_generics);
      }
      collect_type_var_bindings(expected_ty, &expr.ty, &mut bindings);
    }
  }
  let applied_args: Vec<Arc<CalcitTypeAnnotation>> = struct_def
    .generics
    .iter()
    .map(|g| {
      bindings.get(g).cloned().unwrap_or_else(|| {
        let bare = crate::calcit::type_annotation::source_type_variable(g).trim_start_matches('\'');
        if dynamic_generics.contains(g) || dynamic_generics.contains(bare) {
          DYNAMIC_TYPE.clone()
        } else {
          Arc::new(CalcitTypeAnnotation::Never)
        }
      })
    })
    .collect();
  Arc::new(CalcitTypeAnnotation::Struct(struct_def.clone(), Arc::new(applied_args)))
}

pub(super) fn infer_enum_construct_type(
  enum_def: &Arc<CalcitEnumDef>,
  variant: &EdnTag,
  payloads: &[TypedExpr],
) -> Arc<CalcitTypeAnnotation> {
  if enum_def.generics().is_empty() {
    return Arc::new(CalcitTypeAnnotation::enum_type(enum_def.clone()));
  }
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  let mut present_generics: HashSet<Arc<str>> = HashSet::new();
  if let Some(var_def) = enum_def.find_variant_by_name(variant.ref_str()) {
    for (expected_ty, payload) in var_def.payload_types().iter().zip(payloads.iter()) {
      collect_type_var_names_in_template(expected_ty, &mut present_generics);
      collect_type_var_bindings(expected_ty, &payload.ty, &mut bindings);
    }
  }
  let applied_args: Vec<Arc<CalcitTypeAnnotation>> = enum_def
    .generics()
    .iter()
    .map(|g| {
      bindings.get(g).cloned().unwrap_or_else(|| {
        let bare = crate::calcit::type_annotation::source_type_variable(g).trim_start_matches('\'');
        if present_generics.contains(g) || present_generics.contains(bare) {
          DYNAMIC_TYPE.clone()
        } else {
          Arc::new(CalcitTypeAnnotation::Never)
        }
      })
    })
    .collect();
  Arc::new(CalcitTypeAnnotation::Enum(enum_def.clone(), Arc::new(applied_args)))
}

fn collect_type_var_names_in_template(template: &CalcitTypeAnnotation, out: &mut HashSet<Arc<str>>) {
  match template {
    CalcitTypeAnnotation::TypeVar(name) => {
      out.insert(name.clone());
      let bare = crate::calcit::type_annotation::source_type_variable(name).trim_start_matches('\'');
      out.insert(Arc::from(bare));
    }
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Variadic(inner)
    | CalcitTypeAnnotation::Nullable(inner) => collect_type_var_names_in_template(inner, out),
    CalcitTypeAnnotation::Map(k, v) => {
      collect_type_var_names_in_template(k, out);
      collect_type_var_names_in_template(v, out);
    }
    CalcitTypeAnnotation::Tuple(items)
    | CalcitTypeAnnotation::Struct(_, items)
    | CalcitTypeAnnotation::Enum(_, items)
    | CalcitTypeAnnotation::TypeRef(_, items) => {
      for item in items.iter() {
        collect_type_var_names_in_template(item, out);
      }
    }
    CalcitTypeAnnotation::Fn(sig) => {
      for arg in &sig.arg_types {
        collect_type_var_names_in_template(arg, out);
      }
      if let Some(rest) = &sig.rest_type {
        collect_type_var_names_in_template(rest, out);
      }
      collect_type_var_names_in_template(&sig.return_type, out);
    }
    _ => {}
  }
}

pub(super) fn collect_type_var_bindings(
  template: &CalcitTypeAnnotation,
  actual: &Arc<CalcitTypeAnnotation>,
  bindings: &mut HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
) {
  let expanded_actual = CalcitTypeAnnotation::expand_schema_alias(actual);
  match template {
    CalcitTypeAnnotation::TypeVar(name) => {
      if matches!(actual.as_ref(), CalcitTypeAnnotation::Dynamic) {
        return;
      }
      let bare = crate::calcit::type_annotation::source_type_variable(name).trim_start_matches('\'');
      let bare_key: Arc<str> = Arc::from(bare);
      let ticked_key: Arc<str> = Arc::from(format!("'{bare}"));
      for key in [name.clone(), bare_key, ticked_key] {
        match bindings.get(&key) {
          None => {
            bindings.insert(key, actual.clone());
          }
          Some(existing) => {
            let merged = merge_branch_never_type_args(existing, actual);
            bindings.insert(key, merged);
          }
        }
      }
    }
    CalcitTypeAnnotation::List(inner_t) => match expanded_actual.as_ref() {
      CalcitTypeAnnotation::List(inner_a) => {
        collect_type_var_bindings(inner_t, inner_a, bindings);
      }
      CalcitTypeAnnotation::Tuple(slots) => {
        if let Some(hom) = CalcitTypeAnnotation::homogeneous_tuple_item(slots) {
          collect_type_var_bindings(inner_t, hom, bindings);
        }
      }
      _ => {}
    },
    CalcitTypeAnnotation::Set(inner_t) => {
      if let CalcitTypeAnnotation::Set(inner_a) = expanded_actual.as_ref() {
        collect_type_var_bindings(inner_t, inner_a, bindings);
      }
    }
    CalcitTypeAnnotation::Map(k_t, v_t) => {
      if let CalcitTypeAnnotation::Map(k_a, v_a) = expanded_actual.as_ref() {
        collect_type_var_bindings(k_t, k_a, bindings);
        collect_type_var_bindings(v_t, v_a, bindings);
      }
    }
    CalcitTypeAnnotation::Struct(_, t_args) => {
      if let CalcitTypeAnnotation::Struct(_, a_args) | CalcitTypeAnnotation::TypeRef(_, a_args) = actual.as_ref() {
        for (t, a) in t_args.iter().zip(a_args.iter()) {
          collect_type_var_bindings(t, a, bindings);
        }
      }
    }
    CalcitTypeAnnotation::Enum(_, t_args) | CalcitTypeAnnotation::TypeRef(_, t_args) => match actual.as_ref() {
      CalcitTypeAnnotation::Enum(_, a_args) if a_args.is_empty() => {
        let never = Arc::new(CalcitTypeAnnotation::Never);
        for t in t_args.iter() {
          collect_type_var_bindings(t, &never, bindings);
        }
      }
      CalcitTypeAnnotation::Enum(_, a_args) | CalcitTypeAnnotation::TypeRef(_, a_args) => {
        for (t, a) in t_args.iter().zip(a_args.iter()) {
          collect_type_var_bindings(t, a, bindings);
        }
      }
      _ => {}
    },
    CalcitTypeAnnotation::Ref(inner_t, _) => {
      if let CalcitTypeAnnotation::Ref(inner_a, _) = expanded_actual.as_ref() {
        collect_type_var_bindings(inner_t, inner_a, bindings);
      }
    }
    CalcitTypeAnnotation::Nullable(inner_t) => match expanded_actual.as_ref() {
      CalcitTypeAnnotation::Nullable(inner_a) => collect_type_var_bindings(inner_t, inner_a, bindings),
      _ => collect_type_var_bindings(inner_t, &expanded_actual, bindings),
    },
    CalcitTypeAnnotation::Tuple(t_slots) => match expanded_actual.as_ref() {
      CalcitTypeAnnotation::Tuple(a_slots) => {
        for (t, a) in t_slots.iter().zip(a_slots.iter()) {
          collect_type_var_bindings(t, a, bindings);
        }
      }
      CalcitTypeAnnotation::List(elem_a) => {
        for t in t_slots.iter() {
          collect_type_var_bindings(t, elem_a, bindings);
        }
      }
      _ => {}
    },
    CalcitTypeAnnotation::Fn(t_fn) => {
      if let Some(a_fn) = actual.resolve_to_fn() {
        for (t, a) in t_fn.arg_types.iter().zip(a_fn.arg_types.iter()) {
          collect_type_var_bindings(t, a, bindings);
        }
        collect_type_var_bindings(&t_fn.return_type, &a_fn.return_type, bindings);
      }
    }
    _ => {}
  }
}

pub(super) fn extract_enum_generic_bindings(
  scrutinee_ty: &CalcitTypeAnnotation,
  enum_def: Option<&CalcitEnumDef>,
) -> HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> {
  let mut bindings = HashMap::new();
  let Some(def) = enum_def else {
    return bindings;
  };
  let applied_args = match scrutinee_ty {
    CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => args.as_slice(),
    _ => return bindings,
  };
  for (name, arg) in def.generics().iter().zip(applied_args.iter()) {
    bindings.insert(name.clone(), arg.clone());
  }
  bindings
}

pub(super) fn resolve_struct_field_by_name(
  target_ty: &CalcitTypeAnnotation,
  field_name: &str,
) -> Option<(usize, Arc<CalcitTypeAnnotation>)> {
  let struct_def = target_ty.resolve_to_struct()?;
  let idx = struct_def.index_of(field_name)?;
  let field_ty = resolve_struct_field_by_index(target_ty, idx)?;
  Some((idx, field_ty))
}

pub(super) fn resolve_struct_field_by_index(target_ty: &CalcitTypeAnnotation, idx: usize) -> Option<Arc<CalcitTypeAnnotation>> {
  let struct_def = target_ty.resolve_to_struct()?;
  let raw_field_ty = struct_def.field_types.get(idx)?.clone();
  let raw_field_ty = if let Some((declaring_ns, _)) = struct_def.definition_ref.as_deref().and_then(|r| r.rsplit_once('/')) {
    qualify_schema_type_refs_in_ns(&raw_field_ty, declaring_ns)
  } else {
    raw_field_ty
  };
  let applied_args = match target_ty {
    CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => args.as_slice(),
    _ => &[],
  };
  if applied_args.is_empty() || struct_def.generics.is_empty() {
    return Some(raw_field_ty);
  }
  let bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = struct_def
    .generics
    .iter()
    .zip(applied_args.iter())
    .map(|(k, v)| (k.clone(), v.clone()))
    .collect();
  Some(raw_field_ty.substitute_type_vars(&bindings))
}

pub(super) fn lookup_trait_method_type(trait_def: &CalcitTrait, method_name: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  if let Some(idx) = trait_def.method_index(method_name)
    && let Some(ty) = trait_def.method_types.get(idx)
  {
    return Some(ty.clone());
  }
  for required in trait_def.requires.iter() {
    if let Some(ty) = lookup_trait_method_type(required, method_name) {
      return Some(ty);
    }
  }
  None
}

pub(super) fn lookup_trait_method_return_type_with_args(
  trait_def: &CalcitTrait,
  method_name: &str,
  receiver_ty: &Arc<CalcitTypeAnnotation>,
  args: &[TypedExpr],
) -> Option<Arc<CalcitTypeAnnotation>> {
  let method_ty = lookup_trait_method_type(trait_def, method_name)?;
  let fn_sig = method_ty.resolve_to_fn()?;
  let mut bindings = HashMap::new();
  bindings.insert(Arc::from("Self"), receiver_ty.clone());
  bindings.insert(Arc::from("'Self"), receiver_ty.clone());
  if let Some(recv_param_ty) = fn_sig.arg_types.first() {
    collect_type_var_bindings(recv_param_ty, receiver_ty, &mut bindings);
  }
  for (param_ty, arg_expr) in fn_sig.arg_types.iter().skip(1).zip(args.iter()) {
    collect_type_var_bindings(param_ty, &arg_expr.ty, &mut bindings);
  }
  Some(fn_sig.return_type.substitute_type_vars(&bindings))
}

pub(super) fn resolve_method_return_type_for_trait_args(
  receiver_ty: &Arc<CalcitTypeAnnotation>,
  method_name: &str,
  args: &[TypedExpr],
) -> Option<Arc<CalcitTypeAnnotation>> {
  match receiver_ty.as_ref() {
    CalcitTypeAnnotation::DynTrait(trait_def) => lookup_trait_method_return_type_with_args(trait_def, method_name, receiver_ty, args),
    CalcitTypeAnnotation::TraitSet(traits) => traits
      .iter()
      .find_map(|t| lookup_trait_method_return_type_with_args(t, method_name, receiver_ty, args)),
    _ => {
      let ext_traits = extract_external_traits_from_type(receiver_ty.as_ref());
      if !ext_traits.is_empty() {
        return ext_traits
          .iter()
          .find_map(|t| lookup_trait_method_return_type_with_args(t, method_name, receiver_ty, args));
      }
      if let Some((trait_def, _)) = receiver_ty.resolve_to_source_trait_with_ref() {
        return lookup_trait_method_return_type_with_args(&trait_def, method_name, receiver_ty, args);
      }
      let expanded = CalcitTypeAnnotation::expand_schema_alias(receiver_ty);
      if !Arc::ptr_eq(&expanded, receiver_ty) && expanded.as_ref() != receiver_ty.as_ref() {
        return resolve_method_return_type_for_trait_args(&expanded, method_name, args);
      }
      let impls: Vec<Arc<CalcitImpl>> = if let Some(s) = receiver_ty.resolve_to_struct() {
        s.impls
      } else {
        receiver_ty.resolve_to_enum()?.impls
      };
      for imp in impls {
        if let Some(origin) = imp.origin()
          && let Some(ret) = lookup_trait_method_return_type_with_args(origin, method_name, receiver_ty, args)
        {
          return Some(ret);
        }
        if let Some(Calcit::Fn { info, .. }) = imp.get(method_name)
          && !matches!(info.return_type.as_ref(), CalcitTypeAnnotation::Dynamic)
        {
          return Some(info.return_type.clone());
        }
      }
      None
    }
  }
}

pub(super) fn resolve_method_return_type_with_args(
  receiver_ty: &Arc<CalcitTypeAnnotation>,
  method_name: &str,
  args: &[TypedExpr],
) -> Option<Arc<CalcitTypeAnnotation>> {
  if let Some(ret) = resolve_method_return_type_for_trait_args(receiver_ty, method_name, args)
    && !matches!(ret.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never)
    && !ret.contains_type_var()
  {
    return Some(normalize_lexical_type_vars(&ret));
  }
  if let Some(builtin) = infer_builtin_receiver_method_return_type(receiver_ty, method_name, args) {
    return Some(normalize_lexical_type_vars(&builtin));
  }
  resolve_method_return_type_for_trait_args(receiver_ty, method_name, args).map(|r| normalize_lexical_type_vars(&r))
}

fn infer_builtin_receiver_method_return_type(
  receiver_ty: &Arc<CalcitTypeAnnotation>,
  method_name: &str,
  args: &[TypedExpr],
) -> Option<Arc<CalcitTypeAnnotation>> {
  let expanded_recv = CalcitTypeAnnotation::expand_schema_alias(receiver_ty);
  match (expanded_recv.as_ref(), method_name) {
    (CalcitTypeAnnotation::Ref(inner, _), "deref") => Some(inner.clone()),
    (_, "count" | "len" | "utf8-byte-count") => Some(Arc::new(CalcitTypeAnnotation::Number)),
    (
      _,
      "empty?" | "blank?" | "includes?" | "contains?" | "contains-key?" | "contains-value?" | "contains-index?" | "contains-field?"
      | "starts-with?" | "ends-with?" | "some?" | "none?" | "ok?" | "err?" | "any?" | "every?",
    ) => Some(Arc::new(CalcitTypeAnnotation::Bool)),
    (_, "to-string" | "trim" | "escape" | "pad-left" | "pad-right") => Some(Arc::new(CalcitTypeAnnotation::String)),
    (CalcitTypeAnnotation::String, "replace" | "rest" | "slice" | "strip-prefix" | "strip-suffix") => {
      Some(Arc::new(CalcitTypeAnnotation::String))
    }
    (CalcitTypeAnnotation::String, "split" | "split-lines") => {
      Some(Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String))))
    }
    (CalcitTypeAnnotation::String, "first" | "last" | "nth" | "get") => Some(core_option_type(Arc::new(CalcitTypeAnnotation::String))),
    (CalcitTypeAnnotation::String, "find-index") => Some(core_option_type(Arc::new(CalcitTypeAnnotation::Number))),
    (CalcitTypeAnnotation::String, "parse-float") => Some(core_result_type(
      Arc::new(CalcitTypeAnnotation::Number),
      Arc::new(CalcitTypeAnnotation::String),
    )),
    (CalcitTypeAnnotation::String, "to-utf8-bytes") => Some(Arc::new(CalcitTypeAnnotation::Buffer)),
    (CalcitTypeAnnotation::Buffer, "to-utf8") => Some(core_result_type(
      Arc::new(CalcitTypeAnnotation::String),
      Arc::new(CalcitTypeAnnotation::String),
    )),
    (CalcitTypeAnnotation::CirruQuote, "to-list") => Some(core_option_type(Arc::new(CalcitTypeAnnotation::List(Arc::new(
      CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/CirruNode"), Arc::new(vec![])),
    ))))),
    (CalcitTypeAnnotation::CirruQuote, "leaf-text") => Some(core_option_type(Arc::new(CalcitTypeAnnotation::String))),
    (CalcitTypeAnnotation::CirruQuote, "list?" | "leaf?") => Some(Arc::new(CalcitTypeAnnotation::Bool)),
    (CalcitTypeAnnotation::Fn(f_sig), "map") => {
      let g_sig = args.first()?.ty.resolve_to_fn()?;
      Some(compose_fn_map_signature(f_sig, &g_sig))
    }
    (CalcitTypeAnnotation::Fn(_), "mappend") => Some(receiver_ty.clone()),
    (CalcitTypeAnnotation::List(elem), "first" | "last" | "nth" | "get" | "find") => Some(core_option_type(elem.clone())),
    (CalcitTypeAnnotation::List(_), "find-index" | "index-of") => Some(core_option_type(Arc::new(CalcitTypeAnnotation::Number))),
    (CalcitTypeAnnotation::List(_), "join-string" | "join-str") => Some(Arc::new(CalcitTypeAnnotation::String)),
    (
      CalcitTypeAnnotation::List(_),
      "rest" | "butlast" | "reverse" | "slice" | "append" | "prepend" | "concat" | "assoc" | "assoc-before" | "assoc-after" | "dissoc"
      | "distinct" | "sort" | "filter" | "intersperse" | "interpose" | "take" | "take-last" | "drop" | "to-list",
    ) => Some(receiver_ty.clone()),
    (CalcitTypeAnnotation::List(elem), "to-set") => Some(Arc::new(CalcitTypeAnnotation::Set(elem.clone()))),
    (CalcitTypeAnnotation::List(elem), "group-by") => {
      let key_ty = args
        .first()
        .and_then(|cb| cb.ty.resolve_to_fn())
        .map(|sig| sig.return_type.clone())?;
      Some(Arc::new(CalcitTypeAnnotation::Map(
        key_ty,
        Arc::new(CalcitTypeAnnotation::List(elem.clone())),
      )))
    }
    (CalcitTypeAnnotation::List(_), "map" | "map-indexed") => {
      let out = args
        .first()
        .and_then(|cb| cb.ty.resolve_to_fn())
        .map(|sig| sig.return_type.clone())?;
      Some(Arc::new(CalcitTypeAnnotation::List(out)))
    }
    (CalcitTypeAnnotation::Tuple(slots), "map" | "map-indexed") if CalcitTypeAnnotation::homogeneous_tuple_item(slots).is_some() => {
      let out = args
        .first()
        .and_then(|cb| cb.ty.resolve_to_fn())
        .map(|sig| sig.return_type.clone())?;
      Some(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![out; slots.len()]))))
    }
    (CalcitTypeAnnotation::List(_), "apply") => {
      let fs_ty = CalcitTypeAnnotation::expand_schema_alias(&args.first()?.ty);
      if let CalcitTypeAnnotation::List(fn_ty) = fs_ty.as_ref() {
        let out = fn_ty.resolve_to_fn().map(|sig| sig.return_type.clone())?;
        Some(Arc::new(CalcitTypeAnnotation::List(out)))
      } else {
        None
      }
    }
    (CalcitTypeAnnotation::List(_), "fold" | "foldl" | "reduce") => args.first().map(|init| {
      if let Some(cb_ret) = args.get(1).and_then(|cb| cb.ty.resolve_to_fn()).map(|sig| sig.return_type.clone()) {
        refine_never_type_slot(&init.ty, &cb_ret)
      } else {
        init.ty.clone()
      }
    }),
    (CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Set(_) | CalcitTypeAnnotation::Map(_, _), "each") => {
      Some(Arc::new(CalcitTypeAnnotation::Unit))
    }
    (CalcitTypeAnnotation::Set(_), "include" | "exclude" | "union" | "difference" | "intersection" | "filter" | "to-set") => {
      Some(receiver_ty.clone())
    }
    (CalcitTypeAnnotation::Set(elem), "to-list") => Some(Arc::new(CalcitTypeAnnotation::List(elem.clone()))),
    (CalcitTypeAnnotation::Set(_), "map") => {
      let out = args
        .first()
        .and_then(|cb| cb.ty.resolve_to_fn())
        .map(|sig| sig.return_type.clone())?;
      Some(Arc::new(CalcitTypeAnnotation::Set(out)))
    }
    (CalcitTypeAnnotation::Map(_, val), "get") => Some(core_option_type(val.clone())),
    (CalcitTypeAnnotation::Map(_, _), "assoc" | "dissoc" | "merge" | "filter" | "to-map") => Some(receiver_ty.clone()),
    (CalcitTypeAnnotation::Map(k, _), "keys") => Some(Arc::new(CalcitTypeAnnotation::Set(k.clone()))),
    (CalcitTypeAnnotation::Map(_, v), "vals" | "values") => Some(Arc::new(CalcitTypeAnnotation::List(v.clone()))),
    (CalcitTypeAnnotation::Map(_, v), "distinct-values") => Some(Arc::new(CalcitTypeAnnotation::Set(v.clone()))),
    (CalcitTypeAnnotation::Map(k, v), "to-list") => Some(Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Tuple(
      Arc::new(vec![k.clone(), v.clone()]),
    ))))),
    (CalcitTypeAnnotation::Map(k, v), "to-pairs") => Some(Arc::new(CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::Tuple(
      Arc::new(vec![k.clone(), v.clone()]),
    ))))),
    (CalcitTypeAnnotation::Map(_, _), "map-list") => {
      let out = args
        .first()
        .and_then(|cb| cb.ty.resolve_to_fn())
        .map(|sig| sig.return_type.clone())?;
      Some(Arc::new(CalcitTypeAnnotation::List(out)))
    }
    _ => infer_option_or_result_method_return_type(receiver_ty.as_ref(), method_name, args)
      .or_else(|| infer_option_or_result_method_return_type(expanded_recv.as_ref(), method_name, args)),
  }
}
