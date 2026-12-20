use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::Arc;

use crate::{
  builtins,
  calcit::{
    self, Calcit, CalcitEnumDef, CalcitImport, CalcitList, CalcitStructDef, CalcitStructValue, CalcitTypeAnnotation, resolve_type_slot,
  },
  call_stack::CallStackList,
  program, runner,
};

use super::super::{ScopeTypes, resolve_local_type_refs_for_body, resolve_namespace_type_refs_for_body};
use super::*;

pub(super) fn infer_enum_annotation(xs: &CalcitList, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  if xs.len() < 3 {
    return None;
  }
  let enum_arg = xs.get(1)?;
  let enum_proto = resolve_enum_value(enum_arg, scope_types)?;
  infer_enum_annotation_with_proto(xs, enum_proto, scope_types)
}

pub(super) fn infer_enum_annotation_with_proto(
  xs: &CalcitList,
  enum_proto: CalcitEnumDef,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if xs.len() < 3 {
    return None;
  }
  let tag_arg = xs.get(2);

  if enum_proto.generics().is_empty() {
    return Some(Arc::new(CalcitTypeAnnotation::enum_type(Arc::new(enum_proto))));
  }

  let applied_args = infer_enum_applied_args(&enum_proto, tag_arg, xs.iter().skip(3), scope_types).unwrap_or_else(|| {
    enum_proto
      .generics()
      .iter()
      .map(|_| calcit::DYNAMIC_TYPE.clone())
      .collect::<Vec<_>>()
  });
  Some(Arc::new(CalcitTypeAnnotation::Enum(Arc::new(enum_proto), Arc::new(applied_args))))
}

/// Resolve declaration-owned names before substituting caller-owned arguments.
/// Construction and matching must read the same nominal payload contract.
pub(crate) fn resolve_enum_payload_type(definition: &CalcitEnumDef, payload: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  match definition.definition_ref().and_then(|name| name.rsplit_once('/')) {
    Some((declaring_ns, _)) => resolve_namespace_type_refs_for_body(payload, declaring_ns),
    None => payload,
  }
}

pub(super) fn infer_enum_applied_args<'a>(
  enum_proto: &CalcitEnumDef,
  tag_arg: Option<&Calcit>,
  payload_args: impl Iterator<Item = &'a Calcit>,
  scope_types: &ScopeTypes,
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  if enum_proto.generics().is_empty() {
    return Some(vec![]);
  }

  let tag_name = match tag_arg? {
    Calcit::Tag(tag) => tag.ref_str(),
    _ => return None,
  };
  let variant = enum_proto.find_variant_by_name(tag_name)?;
  let payload_args = payload_args.collect::<Vec<_>>();
  if payload_args.len() != variant.arity() {
    return None;
  }
  // Payload parameters belong to the enum declaration. A caller's spelling
  // aliases may resolve captured names, but cannot capture these quantifiers.
  let mut payload_scope = scope_types.clone();
  payload_scope.bind_generics(enum_proto.generics());
  let expected_types = variant
    .payload_types()
    .iter()
    .map(|expected| resolve_local_type_refs_for_body(resolve_enum_payload_type(enum_proto, expected.clone()), &payload_scope))
    .collect::<Vec<_>>();
  let actual_types = payload_args
    .into_iter()
    .map(|payload| resolve_type_value(payload, scope_types).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone()))
    .collect::<Vec<_>>();
  // Constructor variables belong to the enum, not to a same-named caller
  // generic nested in a payload. Reuse the call proof's fresh binder scope.
  let mut proof = scope_types.call_type_proof(enum_proto.generics(), &expected_types, &actual_types);
  proof.prepare_inputs(
    actual_types
      .iter()
      .zip(&expected_types)
      .map(|(actual, expected)| (actual.as_ref(), expected.as_ref())),
  );
  for (expected, actual) in expected_types.iter().zip(&actual_types) {
    if !proof.prove(actual, expected).is_proven() {
      return None;
    }
  }

  // Calls may transport an open argument alongside a captured caller generic.
  // A stored payload must independently satisfy the inferred type: an open
  // peer cannot borrow T from another payload of the same constructor.
  let instantiated = expected_types
    .iter()
    .map(|expected| proof.result_or_open(expected))
    .collect::<Vec<_>>();
  let mut payload_proof = scope_types.call_type_proof(&[], &instantiated, &actual_types);
  for (expected, actual) in instantiated.iter().zip(&actual_types) {
    if !payload_proof.prove(actual, expected).is_proven() {
      return None;
    }
  }

  let used = crate::calcit::type_annotation::free_type_variable_names(variant.payload_types());
  Some(
    enum_proto
      .generics()
      .iter()
      .map(|name| {
        if used.contains(name) {
          proof.result_or_open(&CalcitTypeAnnotation::TypeVar(name.clone()))
        } else {
          crate::calcit::type_annotation::NEVER_TYPE.clone()
        }
      })
      .collect(),
  )
}

pub(super) fn infer_struct_get_type(xs: &CalcitList, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  if xs.len() < 3 {
    return None;
  }
  let struct_arg = xs.get(1)?;
  let field_arg = xs.get(2)?;
  let field_name = extract_field_name(field_arg)?;
  infer_struct_field_type(struct_arg, field_name, scope_types)
}

pub(in super::super) fn non_negative_int_literal(arg: &Calcit) -> Option<usize> {
  match arg {
    Calcit::Number(n) if n.is_finite() && *n >= 0.0 && n.fract() == 0.0 && *n <= usize::MAX as f64 => Some(*n as usize),
    _ => None,
  }
}

/// Infer the return type of `&struct:nth struct_value idx` by looking up the field type at the given index.
pub(super) fn infer_struct_nth_type(xs: &CalcitList, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  if xs.len() < 3 {
    return None;
  }
  let struct_arg = xs.get(1)?;
  let idx = non_negative_int_literal(xs.get(2)?)?;
  let type_info = resolve_type_value(struct_arg, scope_types)?;
  resolve_struct_field_type_by_index(type_info.as_ref(), idx)
}

/// Resolve substituted, declaration-qualified payload slot types for a nominal
/// enum (excluding anonymous `(:: ...)` enums). Returns `None` when any slot
/// retains an uninstantiated parameter from the enum declaration itself.
pub(in super::super) fn resolve_enum_slot_types(
  type_info: &Arc<CalcitTypeAnnotation>,
  nth_index: Option<usize>,
  collect_all_slots: bool,
) -> Option<(CalcitEnumDef, Vec<Arc<CalcitTypeAnnotation>>)> {
  let expanded = CalcitTypeAnnotation::expand_schema_alias(type_info);
  let enum_def = expanded.resolve_to_enum()?;
  if CalcitTypeAnnotation::is_anonymous_enum_def(&enum_def) {
    return None;
  }
  let qualified = enum_def.map_payload_types(|ty| resolve_enum_payload_type(&enum_def, ty.clone()));
  let applied_args = expanded.applied_nominal_args();
  let slots = if collect_all_slots {
    let subst = crate::calcit::type_annotation::build_type_var_subst(qualified.generics(), applied_args);
    qualified.payload_types_at_slot(None, &subst)
  } else {
    qualified.nth_payload_slot_types(applied_args, nth_index)?
  };
  let slot_vars = crate::calcit::type_annotation::free_type_variable_names(&slots);
  if !slot_vars.is_empty() {
    let applied_vars = crate::calcit::type_annotation::free_type_variable_names(applied_args);
    if slot_vars.iter().any(|name| !applied_vars.contains(name)) {
      return None;
    }
  }
  Some((qualified, slots))
}

fn common_enum_slot_type(slots: &[Arc<CalcitTypeAnnotation>]) -> Option<Arc<CalcitTypeAnnotation>> {
  let mut iter = slots.iter().cloned();
  let mut common = iter.next()?;
  for next in iter {
    common = join_return_types(common, next)?;
  }
  (!matches!(common.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never)).then_some(common)
}

/// Infer the return type of `&enum:nth enum_value idx` for nominal enums.
/// Heterogeneous or dynamic multi-variant slots stay open (`None` -> `Dynamic`)
/// rather than projecting to an arbitrary caller-chosen type.
pub(super) fn infer_enum_nth_type(xs: &CalcitList, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  if xs.len() < 3 {
    return None;
  }
  let enum_arg = xs.get(1)?;
  let idx_arg = xs.get(2)?;
  let enum_type = resolve_type_value(enum_arg, scope_types)?;
  let lit_idx = non_negative_int_literal(idx_arg);
  if lit_idx == Some(0) {
    let expanded = CalcitTypeAnnotation::expand_schema_alias(&enum_type);
    let enum_def = expanded.resolve_to_enum()?;
    if CalcitTypeAnnotation::is_anonymous_enum_def(&enum_def) {
      return None;
    }
    return Some(Arc::new(CalcitTypeAnnotation::Tag));
  }
  let (_, slots) = resolve_enum_slot_types(&enum_type, lit_idx, false)?;
  common_enum_slot_type(&slots)
}

/// Infer the element type of `&enum:params enum_value` when every payload
/// across all variants shares one provable common type.
pub(super) fn infer_enum_params_type(xs: &CalcitList, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  if xs.len() < 2 {
    return None;
  }
  let enum_type = resolve_type_value(xs.get(1)?, scope_types)?;
  let (_, slots) = resolve_enum_slot_types(&enum_type, None, true)?;
  let common = common_enum_slot_type(&slots)?;
  Some(Arc::new(CalcitTypeAnnotation::List(common)))
}

pub(super) fn infer_struct_value_literal_type(xs: &CalcitList, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  if xs.len() < 2 {
    return None;
  }
  let proto_arg = xs.get(1)?;
  let struct_value = resolve_struct_value(proto_arg, scope_types)?;
  infer_struct_value_literal_type_with_proto(xs, struct_value, scope_types)
}

pub(super) fn infer_struct_value_literal_type_with_proto(
  xs: &CalcitList,
  struct_value: CalcitStructValue,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if xs.len() < 2 {
    return None;
  }
  if struct_value.struct_ref.generics.is_empty() {
    return Some(Arc::new(CalcitTypeAnnotation::struct_type(struct_value.struct_ref)));
  }

  let field_values = collect_struct_literal_values(xs, &struct_value)?;
  let applied_args = infer_struct_applied_args(struct_value.struct_ref.as_ref(), field_values.iter(), scope_types);
  Some(Arc::new(CalcitTypeAnnotation::Struct(
    struct_value.struct_ref,
    Arc::new(applied_args),
  )))
}

pub(super) fn infer_struct_literal_type(xs: &CalcitList) -> Option<Arc<CalcitTypeAnnotation>> {
  let args = xs.iter().skip(1).map(normalize_static_metadata_form).collect::<Vec<_>>();
  match builtins::structs::new_struct(&args).ok()? {
    Calcit::StructDef(struct_def) => Some(Arc::new(CalcitTypeAnnotation::StructDef(struct_def))),
    _ => None,
  }
}

pub(super) fn infer_enum_literal_type(xs: &CalcitList) -> Option<Arc<CalcitTypeAnnotation>> {
  let args = xs.iter().skip(1).map(normalize_static_metadata_form).collect::<Vec<_>>();
  match builtins::structs::new_enum(&args).ok()? {
    Calcit::EnumDef(enum_def) => Some(Arc::new(CalcitTypeAnnotation::EnumDef(enum_def))),
    _ => None,
  }
}

pub(crate) fn infer_struct_field_type(
  receiver: &Calcit,
  field_name: &str,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let type_info = resolve_type_value(receiver, scope_types)?;
  resolve_struct_field_type(type_info.as_ref(), field_name)
}

pub(in super::super) fn resolve_struct_field_type(
  type_info: &CalcitTypeAnnotation,
  field_name: &str,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let idx = type_info.resolve_to_struct()?.index_of(field_name)?;
  resolve_struct_field_type_by_index(type_info, idx)
}

pub(crate) fn resolve_struct_field_type_by_index(type_info: &CalcitTypeAnnotation, idx: usize) -> Option<Arc<CalcitTypeAnnotation>> {
  let (struct_def, definition_ref) = type_info.resolve_to_struct_with_ref()?;
  let struct_def = match definition_ref {
    Some((ns, def)) if struct_def.definition_ref.is_none() => struct_def.with_definition_ref(&ns, &def),
    _ => struct_def,
  };
  // Resolve declaration-owned names before substituting caller-owned generic
  // arguments, and use the same contract for reads, writes and construction.
  struct_def.instantiated_field_type(idx, type_info.applied_nominal_args(), |ty, ns| {
    resolve_namespace_type_refs_for_body(ty.clone(), ns)
  })
}

pub(super) fn infer_struct_applied_args<'a>(
  struct_def: &CalcitStructDef,
  values: impl Iterator<Item = &'a Calcit>,
  scope_types: &ScopeTypes,
) -> Vec<Arc<CalcitTypeAnnotation>> {
  if struct_def.generics.is_empty() {
    return vec![];
  }

  let prototype = CalcitTypeAnnotation::struct_type(Arc::new(struct_def.clone()));
  let fields = values
    .enumerate()
    .filter_map(|(index, value)| {
      let expected = resolve_struct_field_type_by_index(&prototype, index)?;
      // Empty collection literals (`[]`, `{}`, `#{}`) carry no element/entry
      // type evidence on their own, so return-context instantiation leaves
      // unbound container generics open rather than fixing them to `Never`.
      if super::super::empty_container_has_no_type_evidence(value, expected.as_ref()) {
        return None;
      }
      // A field with no declared generic cannot contribute to its bindings.
      // Its ordinary constructor check still validates the field independently.
      struct_def
        .generics
        .iter()
        .any(|name| expected.contains_type_var_named(name))
        .then(|| {
          (
            expected,
            resolve_type_value(value, scope_types).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone()),
          )
        })
    })
    .collect::<Vec<_>>();
  let expected_types = fields.iter().map(|(expected, _)| expected.clone()).collect::<Vec<_>>();
  let actual_types = fields.iter().map(|(_, actual)| actual.clone()).collect::<Vec<_>>();
  let mut proof = scope_types.call_type_proof(&struct_def.generics, &expected_types, &actual_types);
  proof.prepare_inputs(fields.iter().map(|(expected, actual)| (actual.as_ref(), expected.as_ref())));
  for (expected, actual) in fields {
    if proof.prove(&actual, &expected).is_mismatch() {
      return struct_def.generics.iter().map(|_| calcit::DYNAMIC_TYPE.clone()).collect();
    }
  }

  struct_def
    .generics
    .iter()
    .map(|name| proof.result_or_open(&CalcitTypeAnnotation::TypeVar(name.clone())))
    .collect()
}

pub(in super::super) fn infer_struct_value_annotation(
  struct_value: &CalcitStructValue,
  scope_types: &ScopeTypes,
) -> Arc<CalcitTypeAnnotation> {
  if struct_value.struct_ref.generics.is_empty() {
    Arc::new(CalcitTypeAnnotation::struct_type(struct_value.struct_ref.clone()))
  } else {
    let applied_args = infer_struct_applied_args(struct_value.struct_ref.as_ref(), struct_value.values.iter(), scope_types);
    Arc::new(CalcitTypeAnnotation::Struct(
      struct_value.struct_ref.clone(),
      Arc::new(applied_args),
    ))
  }
}

pub(in super::super) fn collect_struct_literal_values(xs: &CalcitList, struct_value: &CalcitStructValue) -> Option<Vec<Calcit>> {
  if xs.len() < 2 {
    return None;
  }

  let mut values = vec![Calcit::Nil; struct_value.struct_ref.fields.len()];
  let pair_count = (xs.len().saturating_sub(2)) / 2;
  for idx in 0..pair_count {
    let k_idx = idx * 2 + 2;
    let v_idx = k_idx + 1;
    let key = xs.get(k_idx)?;
    let value = xs.get(v_idx)?;
    let field_name = match key {
      Calcit::Tag(tag) => tag.ref_str(),
      Calcit::Symbol { sym, .. } | Calcit::Str(sym) => sym,
      _ => continue,
    };
    if let Some(pos) = struct_value.index_of(field_name) {
      value.clone_into(&mut values[pos]);
    }
  }

  Some(values)
}

pub(crate) fn extract_field_name(field_arg: &Calcit) -> Option<&str> {
  match field_arg {
    Calcit::Tag(tag) => Some(tag.ref_str()),
    Calcit::Str(s) => Some(s.as_ref()),
    Calcit::Symbol { sym, .. } => Some(sym.as_ref()),
    _ => None,
  }
}

// ---------------------------------------------------------------------------
// Value resolution helpers
// ---------------------------------------------------------------------------

pub(crate) fn resolve_program_value_for_preprocess(ns: &str, def: &str, def_id: Option<u32>) -> Option<Calcit> {
  if let Some(value) = program::lookup_runtime_ready(ns, def) {
    return Some(value);
  }
  let call_stack = CallStackList::default();
  // Preserve runtime lookup's existing cache selection. Preparing a missing
  // entry must not initiate a new proof audit of already compiled metadata.
  if program::lookup_compiled_def(ns, def).is_none() && program::has_def_code(ns, def) {
    super::super::ensure_ns_def_compiled(ns, def, &RefCell::new(vec![]), &call_stack).ok()?;
  }
  let pending = super::super::session::with_session(|s| {
    s.flags
      .preprocess_compile_guard
      .borrow()
      .iter()
      .filter_map(|(namespace, definition)| program::lookup_def_id(namespace, definition))
      .collect::<HashSet<_>>()
  });
  if !pending.is_empty() && program::compiled_initializer_has_pending_dependency(ns, def, &pending) {
    // Declaration-based inference can read the nominal shape while its impl
    // is compiling. Executing that attachment now would cache a transient failure.
    return None;
  }
  runner::evaluate_symbol_from_program(def, ns, def_id, &call_stack).ok()
}

pub(crate) fn resolve_enum_value(target: &Calcit, scope_types: &ScopeTypes) -> Option<CalcitEnumDef> {
  resolve_enum_value_inner(target, scope_types, false).0
}

pub(super) fn resolve_enum_value_inner(
  target: &Calcit,
  scope_types: &ScopeTypes,
  track_completeness: bool,
) -> (Option<CalcitEnumDef>, bool) {
  fn resolve_named_enum(ns: &str, def: &str, def_id: Option<u32>) -> (Option<CalcitEnumDef>, bool) {
    if !definition_has_pending_impl_compilation(ns, def) {
      match resolve_program_value_for_preprocess(ns, def, def_id) {
        Some(Calcit::EnumDef(enum_def)) => return (Some(enum_def.as_ref().to_owned()), true),
        Some(Calcit::Struct(struct_value)) => return (CalcitEnumDef::from_struct(struct_value).ok(), true),
        _ => {}
      }
    }
    // A trait method can request its own enum while its impl attachment
    // is still compiling. Recover only the declared nominal shape; do not
    // execute the attachment or fabricate its unfinished method table.
    let declared = CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{def}")), Arc::new(vec![])).resolve_to_enum();
    (declared, false)
  }

  match target {
    Calcit::EnumDef(enum_def) => (Some(enum_def.as_ref().to_owned()), true),
    Calcit::Struct(struct_value) => (CalcitEnumDef::from_struct(struct_value.to_owned()).ok(), true),
    Calcit::Symbol { sym, info, .. } if !scope_types.contains_key(sym) => resolve_named_enum(&info.at_ns, sym, None),
    Calcit::Import(CalcitImport { ns, def, def_id, .. }) => resolve_named_enum(ns, def, *def_id),
    _ => {
      let (ty, complete) = if track_completeness {
        resolve_type_and_impl_completeness(target, scope_types)
      } else {
        (resolve_type_value(target, scope_types), false)
      };
      let Some(t) = ty else {
        return (None, false);
      };
      let unwrapped = match t.as_ref() {
        CalcitTypeAnnotation::TypeSlot(name) => match resolve_type_slot(name) {
          Some(slot) => slot,
          None => return (None, false),
        },
        _ => t,
      };
      let is_type_ref =
        matches!(unwrapped.as_ref(), CalcitTypeAnnotation::TypeRef(_, _)) && !is_statically_coherent_nominal_ready(unwrapped.as_ref());
      let resolved = match unwrapped.as_ref() {
        // Definition values stay distinct from enum instances in ordinary type
        // matching. Constructor inference is the one context that deliberately
        // unwraps the definition metadata into its resulting instance type.
        CalcitTypeAnnotation::EnumDef(enum_def) => Some(enum_def.as_ref().to_owned()),
        _ => unwrapped.resolve_to_enum(),
      };
      let is_complete = resolved.is_some() && complete && !is_type_ref;
      (resolved, is_complete)
    }
  }
}

pub(crate) fn resolve_struct_value(target: &Calcit, scope_types: &ScopeTypes) -> Option<CalcitStructValue> {
  resolve_struct_value_inner(target, scope_types, false).0
}

pub(super) fn resolve_struct_value_inner(
  target: &Calcit,
  scope_types: &ScopeTypes,
  track_completeness: bool,
) -> (Option<CalcitStructValue>, bool) {
  fn declared_prototype(ns: &str, def: &str) -> Option<CalcitStructValue> {
    // An impl can refer back to a constructor while its attachment is still
    // compiling. Retain only the declaration's data shape and identity, as
    // enum constructor resolution does; do not execute the unfinished impl.
    let definition = CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{def}")), Arc::new(vec![])).resolve_to_struct()?;
    let values = vec![Calcit::Nil; definition.fields.len()];
    Some(CalcitStructValue::from_values(Arc::new(definition), values))
  }
  fn resolve_named_struct(ns: &str, def: &str, def_id: Option<u32>) -> (Option<CalcitStructValue>, bool) {
    if !definition_has_pending_impl_compilation(ns, def) {
      match resolve_program_value_for_preprocess(ns, def, def_id) {
        Some(Calcit::Struct(struct_value)) => return (Some(struct_value), true),
        Some(Calcit::EnumDef(enum_def)) => return (Some(enum_def.to_struct_prototype()), true),
        Some(Calcit::StructDef(struct_def)) => {
          let values = vec![Calcit::Nil; struct_def.fields.len()];
          return (Some(CalcitStructValue::from_values(struct_def, values)), true);
        }
        _ => {}
      }
    }
    (declared_prototype(ns, def), false)
  }
  match target {
    Calcit::Struct(struct_value) => (Some(struct_value.to_owned()), true),
    Calcit::EnumDef(enum_def) => (Some(enum_def.to_struct_prototype()), true),
    Calcit::StructDef(struct_def) => {
      let values = vec![Calcit::Nil; struct_def.fields.len()];
      (Some(CalcitStructValue::from_values(struct_def.to_owned(), values)), true)
    }
    Calcit::Symbol { sym, info, .. } if !scope_types.contains_key(sym) => resolve_named_struct(&info.at_ns, sym, None),
    Calcit::Import(CalcitImport { ns, def, def_id, .. }) => resolve_named_struct(ns, def, *def_id),
    _ => {
      let (ty, complete) = if track_completeness {
        resolve_type_and_impl_completeness(target, scope_types)
      } else {
        (resolve_type_value(target, scope_types), false)
      };
      let Some(t) = ty else {
        return (None, false);
      };
      let is_type_ref = matches!(t.as_ref(), CalcitTypeAnnotation::TypeRef(_, _)) && !is_statically_coherent_nominal_ready(t.as_ref());
      let value = match t.as_ref() {
        // As above, only the explicit struct-construction path unwraps a
        // StructDef or EnumDef into the nominal metadata of the instance being created.
        // Share the bound definition object: a definition created inside a
        // function has no source `definition_ref`, so this lexical binding
        // is the only identity a same-scope annotation can be proven against.
        CalcitTypeAnnotation::StructDef(struct_def) => {
          CalcitStructValue::from_values(struct_def.clone(), vec![Calcit::Nil; struct_def.fields.len()])
        }
        CalcitTypeAnnotation::EnumDef(enum_def) => enum_def.to_struct_prototype(),
        _ => match t.resolve_to_struct() {
          Some(def) => {
            let values = vec![Calcit::Nil; def.fields.len()];
            CalcitStructValue::from_values(Arc::new(def), values)
          }
          None => return (None, false),
        },
      };
      (Some(value), complete && !is_type_ref)
    }
  }
}
