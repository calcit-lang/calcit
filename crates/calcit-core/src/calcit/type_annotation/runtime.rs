use super::*;

/// Check if a runtime `Calcit` value matches the expected `CalcitTypeAnnotation`.
/// Used for runtime type validation when creating structs (`%{}`) and enums (`%::`).
/// `List`, `Set` and `Map` are checked element by element, a `Ref` by its current content.
/// Returns `true` if the value is compatible with the declared type.
/// `Dynamic` types always match. `Nil` matches legacy Optional and JS-nullish boundary types.
pub fn value_matches_type_annotation(value: &Calcit, expected: &CalcitTypeAnnotation) -> bool {
  match expected {
    CalcitTypeAnnotation::Never => false,
    CalcitTypeAnnotation::Dynamic => true,
    CalcitTypeAnnotation::Nil => matches!(value, Calcit::Nil),
    CalcitTypeAnnotation::Unit => matches!(value, Calcit::Unit),
    CalcitTypeAnnotation::Nullable(inner) => matches!(value, Calcit::Nil) || value_matches_type_annotation(value, inner),
    CalcitTypeAnnotation::JsPromise(_) => true, // opaque JS Promise host handle
    CalcitTypeAnnotation::Bool => matches!(value, Calcit::Bool(_)),
    CalcitTypeAnnotation::Number => matches!(value, Calcit::Number(_)),
    CalcitTypeAnnotation::Numeric(kind) => matches!(value, Calcit::Number(number) if kind.accepts(*number)),
    CalcitTypeAnnotation::String => matches!(value, Calcit::Str(_)),
    CalcitTypeAnnotation::Symbol => matches!(value, Calcit::Symbol { .. }),
    CalcitTypeAnnotation::Tag => matches!(value, Calcit::Tag(_)),
    // Containers are checked element by element: a `List Number` holding a
    // string is a mismatch. Open element types skip the walk.
    CalcitTypeAnnotation::List(item) => match value {
      Calcit::List(xs) => runtime_walk_skips(item) || xs.iter().all(|x| value_matches_type_annotation(x, item)),
      _ => false,
    },
    CalcitTypeAnnotation::Tuple(items) => match value {
      Calcit::List(xs) => {
        xs.len() == items.len()
          && xs
            .iter()
            .zip(items.iter())
            .all(|(x, item)| runtime_walk_skips(item) || value_matches_type_annotation(x, item))
      }
      _ => false,
    },
    CalcitTypeAnnotation::Map(key, item) => match value {
      Calcit::Map(xs) => {
        let (skip_key, skip_item) = (runtime_walk_skips(key), runtime_walk_skips(item));
        (skip_key && skip_item)
          || xs
            .iter()
            .all(|(k, v)| (skip_key || value_matches_type_annotation(k, key)) && (skip_item || value_matches_type_annotation(v, item)))
      }
      _ => false,
    },
    CalcitTypeAnnotation::Set(item) => match value {
      Calcit::Set(xs) => runtime_walk_skips(item) || xs.iter().all(|x| value_matches_type_annotation(x, item)),
      _ => false,
    },
    // A Ref is checked by its current content, like decoders and JS validators do.
    CalcitTypeAnnotation::Ref(item, _) => match value {
      Calcit::Ref(_, cell) => {
        if runtime_walk_skips(item) {
          return true;
        }
        // A ref can hold itself, for example through a union with a `Ref` member.
        // Meeting the same ref under the same annotation again is accepted, which
        // keeps the check finite.
        let key = Arc::as_ptr(cell) as *const () as usize;
        let Some(_visit) = RefVisit::enter(key, item) else {
          return true;
        };
        // Clone the content and release the lock before recursing, so a nested Ref cannot re-lock it.
        let current = cell.lock().ok().map(|guard| guard.clone());
        current.is_some_and(|inner| value_matches_type_annotation(&inner, item))
      }
      _ => false,
    },
    CalcitTypeAnnotation::Buffer => matches!(value, Calcit::Buffer(_)),
    CalcitTypeAnnotation::BufList(item) => match value {
      Calcit::BufList(buf) => {
        if runtime_walk_skips(item) {
          return true;
        }
        let key = Arc::as_ptr(buf) as *const () as usize;
        let Some(_visit) = RefVisit::enter(key, item) else {
          return true;
        };
        let items = buf.lock().ok().map(|guard| guard.clone());
        items.is_some_and(|xs| xs.iter().all(|el| value_matches_type_annotation(el, item)))
      }
      _ => false,
    },
    CalcitTypeAnnotation::CirruQuote => matches!(value, Calcit::CirruQuote(_)),
    CalcitTypeAnnotation::Method => matches!(value, Calcit::Method(_, crate::calcit::MethodKind::Invoke(_))),
    CalcitTypeAnnotation::DynFn | CalcitTypeAnnotation::Fn(_) => matches!(value, Calcit::Fn { .. } | Calcit::Proc(_)),
    CalcitTypeAnnotation::Macro(_) => matches!(value, Calcit::Macro { .. }),
    CalcitTypeAnnotation::Syntax(_) => false,
    CalcitTypeAnnotation::Struct(expected_struct, _) => {
      if expected_struct.definition_ref.as_deref() == Some("calcit.core/NativeAsyncCapability") {
        return is_native_async_capability_value(value);
      }
      match value {
        Calcit::Struct(r) => r.struct_ref.name == expected_struct.name,
        _ => false,
      }
    }
    CalcitTypeAnnotation::Enum(expected_enum, _) => match value {
      Calcit::Enum(t) => t.sum_type.as_ref().is_some_and(|st| st.name() == expected_enum.name()),
      _ => false,
    },
    CalcitTypeAnnotation::TypeRef(expected_name, expected_args) => {
      if let Some(nominal) = expected.resolve_to_struct() {
        if nominal.definition_ref.as_deref() == Some("calcit.core/NativeAsyncCapability") {
          return is_native_async_capability_value(value);
        }
        return matches!(value, Calcit::Struct(actual) if actual.struct_ref.same_nominal_definition(&nominal));
      }
      if let Some(nominal) = expected.resolve_to_enum() {
        return matches!(value, Calcit::Enum(actual) if actual.sum_type.as_ref().is_some_and(|actual| actual.same_nominal_definition(&nominal)));
      }
      if expected.resolve_to_external_object_trait_with_ref().is_some() {
        return true;
      }
      // A union admits any value that matches one of its members.
      if let Some(union_def) = expected.resolve_to_union() {
        return union_def.checked_members().is_ok_and(|members| {
          members
            .iter()
            .any(|member| value_matches_type_annotation(value, member.annotation.as_ref()))
        });
      }
      // An explicit alias is a structural contract, not a nominal name.
      // Expand it before the short-name fallback so an unrelated Struct or
      // Enum with the same name cannot satisfy the aliased type.
      if expected_args.is_empty()
        && let Some(resolved) = resolve_type_ref_as_schema(expected_name, &[])
      {
        let Ok(_guard) = enter_alias_relation(expected_name, expected, false, false) else {
          return false;
        };
        return value_matches_type_annotation(value, resolved.as_ref());
      }
      match value {
        Calcit::Struct(r) => CalcitTypeAnnotation::type_ref_name_matches(expected_name, r.struct_ref.name.ref_str()),
        Calcit::Enum(t) => t
          .sum_type
          .as_ref()
          .is_some_and(|st| CalcitTypeAnnotation::type_ref_name_matches(expected_name, st.name().ref_str())),
        _ => false,
      }
    }
    CalcitTypeAnnotation::StructDef(expected_struct) => match value {
      Calcit::StructDef(struct_def) => struct_def.name == expected_struct.name,
      _ => false,
    },
    CalcitTypeAnnotation::EnumDef(expected_enum) => match value {
      Calcit::EnumDef(enum_def) => enum_def.name() == expected_enum.name(),
      _ => false,
    },
    CalcitTypeAnnotation::DynTrait(expected_trait) => match value {
      Calcit::DynTrait(dt) => CalcitTypeAnnotation::trait_references_match(&dt.trait_def, expected_trait.as_ref()),
      _ => false,
    },
    CalcitTypeAnnotation::TraitSet(traits) => {
      if expected.resolve_to_external_object_trait_with_ref().is_some() {
        return true;
      }
      match value {
        Calcit::Struct(r) => traits
          .iter()
          .all(|trait_def| r.struct_ref.impls.iter().any(|imp| imp.matches_trait_reference(trait_def.as_ref()))),
        Calcit::Enum(t) => traits
          .iter()
          .all(|trait_def| t.impls().iter().any(|imp| imp.matches_trait_reference(trait_def.as_ref()))),
        Calcit::DynTrait(dt) => traits
          .iter()
          .all(|trait_def| CalcitTypeAnnotation::trait_annotation_proves(&dt.trait_def, trait_def.as_ref())),
        _ => false,
      }
    }
    CalcitTypeAnnotation::OpenFamily(family) => match family {
      OpenTypeFamily::Struct => matches!(value, Calcit::Struct(_)),
      OpenTypeFamily::Enum => matches!(value, Calcit::Enum(_)),
      OpenTypeFamily::StructDef => matches!(value, Calcit::StructDef(_)),
      OpenTypeFamily::EnumDef => matches!(value, Calcit::EnumDef(_)),
      OpenTypeFamily::UnionDef => matches!(value, Calcit::UnionDef(_)),
      OpenTypeFamily::TraitDef => matches!(value, Calcit::Trait(_)),
      OpenTypeFamily::ImplDef => matches!(value, Calcit::Impl(_)),
      OpenTypeFamily::EncodedData => true,
    },
    CalcitTypeAnnotation::TraitDef(expected) => {
      matches!(value, Calcit::Trait(actual) if CalcitTypeAnnotation::trait_references_match(actual, expected))
    }
    CalcitTypeAnnotation::ImplDef(expected) => {
      matches!(value, Calcit::Impl(actual) if CalcitTypeAnnotation::impl_references_match(actual, expected))
    }
    CalcitTypeAnnotation::Union(union_def) => union_def
      .members()
      .iter()
      .any(|member| value_matches_type_annotation(value, member)),
    // Generic type variables cannot be checked at runtime; allow any value
    CalcitTypeAnnotation::TypeVar(_) => true,
    CalcitTypeAnnotation::Variadic(inner) => matches!(value, Calcit::List(_)) || value_matches_type_annotation(value, inner),
    CalcitTypeAnnotation::TypeSlot(name) => {
      if let Some(resolved) = resolve_type_slot(name) {
        value_matches_type_annotation(value, &resolved)
      } else {
        true // unbound slot: permissive like Dynamic
      }
    }
    CalcitTypeAnnotation::AssocType(base, assoc, args) => {
      let projected = CalcitTypeAnnotation::project_associated_type_with_args(base.clone(), assoc.clone(), args.clone());
      if matches!(projected.as_ref(), CalcitTypeAnnotation::AssocType(_, _, _)) {
        true
      } else {
        value_matches_type_annotation(value, &projected)
      }
    }
    CalcitTypeAnnotation::JsObject => true, // opaque external data, allow any
    CalcitTypeAnnotation::FfiResource => is_native_ffi_resource_value(value),
    CalcitTypeAnnotation::Any => matches!(value, Calcit::AnyBox(_)),
  }
}

pub(crate) fn is_native_ffi_resource_ref(reference: &cirru_edn::EdnAnyRef) -> bool {
  #[cfg(not(target_arch = "wasm32"))]
  {
    crate::wasm::ffi_abi::is_native_ffi_resource(reference)
  }
  #[cfg(target_arch = "wasm32")]
  {
    let _ = reference;
    false
  }
}

pub(crate) fn is_native_ffi_resource_value(value: &Calcit) -> bool {
  matches!(value, Calcit::AnyRef(reference) if is_native_ffi_resource_ref(reference))
}

pub(crate) fn is_native_async_capability_ref(reference: &cirru_edn::EdnAnyRef) -> bool {
  #[cfg(not(target_arch = "wasm32"))]
  {
    crate::wasm::ffi_abi::is_native_async_capability(reference)
  }
  #[cfg(target_arch = "wasm32")]
  {
    let _ = reference;
    false
  }
}

pub(crate) fn is_native_async_capability_value(value: &Calcit) -> bool {
  matches!(value, Calcit::AnyRef(reference) if is_native_async_capability_ref(reference))
}

/// Element types that every runtime value satisfies, so a container walk can be skipped.
pub(super) fn runtime_open_type(annotation: &CalcitTypeAnnotation) -> bool {
  matches!(
    annotation,
    CalcitTypeAnnotation::Dynamic
      | CalcitTypeAnnotation::TypeVar(_)
      | CalcitTypeAnnotation::JsObject
      | CalcitTypeAnnotation::JsPromise(_)
  )
}

/// Element types that the container walk leaves to static checking, because the
/// runtime matcher is narrower than the static rule: core values can satisfy a
/// trait, and tags can stand in for `Fn`. Elements of these types are not checked;
/// the container's own kind still is.
pub(super) fn runtime_walk_skips(annotation: &CalcitTypeAnnotation) -> bool {
  match annotation {
    CalcitTypeAnnotation::TraitSet(_) | CalcitTypeAnnotation::DynFn | CalcitTypeAnnotation::Fn(_) => true,
    // Nested containers still check their own kind and apply this rule to their own elements.
    CalcitTypeAnnotation::Nullable(item) => runtime_walk_skips(item),
    other => runtime_open_type(other),
  }
}

thread_local! {
  /// Refs being checked on this thread, with the annotation each is checked against.
  pub(super) static RUNTIME_REF_VISITS: RefCell<Vec<(usize, CalcitTypeAnnotation)>> = const { RefCell::new(Vec::new()) };
}

pub(super) struct RefVisit;

impl RefVisit {
  /// Returns `None` when this ref is already being checked against `annotation`.
  pub(super) fn enter(key: usize, annotation: &CalcitTypeAnnotation) -> Option<Self> {
    RUNTIME_REF_VISITS.with(|visits| {
      let mut visits = visits.borrow_mut();
      if visits.iter().any(|(k, a)| *k == key && a == annotation) {
        None
      } else {
        visits.push((key, annotation.clone()));
        Some(RefVisit)
      }
    })
  }
}

impl Drop for RefVisit {
  fn drop(&mut self) {
    RUNTIME_REF_VISITS.with(|visits| {
      visits.borrow_mut().pop();
    });
  }
}

pub(super) fn infer_runtime_struct_applied_args(struct_def: &CalcitStructDef, values: &[Calcit]) -> Vec<Arc<CalcitTypeAnnotation>> {
  if struct_def.generics.is_empty() {
    return vec![];
  }

  let mut bindings: TypeBindings = HashMap::new();
  for (value, expected_type) in values.iter().zip(struct_def.field_types.iter()) {
    collect_runtime_type_bindings(value, expected_type.as_ref(), &mut bindings);
  }

  struct_def
    .generics
    .iter()
    .map(|name| bindings.get(name).cloned().unwrap_or_else(|| crate::calcit::DYNAMIC_TYPE.clone()))
    .collect()
}

pub(super) fn infer_runtime_enum_applied_args(
  enum_def: &CalcitEnumDef,
  enum_value: &CalcitEnumValue,
) -> Vec<Arc<CalcitTypeAnnotation>> {
  if enum_def.generics().is_empty() {
    return vec![];
  }

  let Some(Calcit::Tag(tag)) = Some(enum_value.tag.as_ref()) else {
    return enum_def.generics().iter().map(|_| crate::calcit::DYNAMIC_TYPE.clone()).collect();
  };
  let Some(variant) = enum_def.find_variant(tag) else {
    return enum_def.generics().iter().map(|_| crate::calcit::DYNAMIC_TYPE.clone()).collect();
  };

  let mut bindings: TypeBindings = HashMap::new();
  for (value, expected_type) in enum_value.extra.iter().zip(variant.payload_types().iter()) {
    collect_runtime_type_bindings(value, expected_type.as_ref(), &mut bindings);
  }

  enum_def
    .generics()
    .iter()
    .map(|name| bindings.get(name).cloned().unwrap_or_else(|| crate::calcit::DYNAMIC_TYPE.clone()))
    .collect()
}

pub fn infer_runtime_value_type(value: &Calcit) -> Arc<CalcitTypeAnnotation> {
  match value {
    Calcit::Nil => Arc::new(CalcitTypeAnnotation::Nil),
    Calcit::Unit => Arc::new(CalcitTypeAnnotation::Unit),
    Calcit::Bool(_) => Arc::new(CalcitTypeAnnotation::Bool),
    Calcit::Number(_) => Arc::new(CalcitTypeAnnotation::Number),
    Calcit::Str(_) => Arc::new(CalcitTypeAnnotation::String),
    Calcit::Symbol { .. } => Arc::new(CalcitTypeAnnotation::Symbol),
    Calcit::Tag(_) => Arc::new(CalcitTypeAnnotation::Tag),
    Calcit::List(_) => Arc::new(CalcitTypeAnnotation::List(crate::calcit::DYNAMIC_TYPE.clone())),
    Calcit::Map(_) => Arc::new(CalcitTypeAnnotation::Map(
      crate::calcit::DYNAMIC_TYPE.clone(),
      crate::calcit::DYNAMIC_TYPE.clone(),
    )),
    Calcit::Set(_) => Arc::new(CalcitTypeAnnotation::Set(crate::calcit::DYNAMIC_TYPE.clone())),
    Calcit::Ref(..) => Arc::new(CalcitTypeAnnotation::Ref(
      crate::calcit::DYNAMIC_TYPE.clone(),
      crate::calcit::FnOpenReasonNote(None),
    )),
    Calcit::Buffer(_) => Arc::new(CalcitTypeAnnotation::Buffer),
    Calcit::BufList(_) => Arc::new(CalcitTypeAnnotation::BufList(crate::calcit::DYNAMIC_TYPE.clone())),
    Calcit::CirruQuote(_) => Arc::new(CalcitTypeAnnotation::CirruQuote),
    Calcit::AnyBox(_) => Arc::new(CalcitTypeAnnotation::Any),
    Calcit::AnyRef(reference) if is_native_ffi_resource_ref(reference) => Arc::new(CalcitTypeAnnotation::FfiResource),
    Calcit::Method(_, crate::calcit::MethodKind::Invoke(_)) => Arc::new(CalcitTypeAnnotation::Method),
    Calcit::Fn { info, .. } => Arc::new(CalcitTypeAnnotation::from_calcit_fn(info)),
    Calcit::Proc(proc) => proc
      .get_type_signature()
      .map(|signature| {
        Arc::new(CalcitTypeAnnotation::from_proc_parts(
          signature.arg_types.clone(),
          signature.return_type.clone(),
          proc.arity(),
        ))
      })
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::DynFn)),
    Calcit::Struct(struct_value) => {
      if struct_value.struct_ref.generics.is_empty() {
        Arc::new(CalcitTypeAnnotation::struct_type(struct_value.struct_ref.clone()))
      } else {
        Arc::new(CalcitTypeAnnotation::Struct(
          struct_value.struct_ref.clone(),
          Arc::new(infer_runtime_struct_applied_args(
            struct_value.struct_ref.as_ref(),
            struct_value.values.as_ref(),
          )),
        ))
      }
    }
    Calcit::StructDef(struct_def) => Arc::new(CalcitTypeAnnotation::StructDef(struct_def.to_owned())),
    Calcit::Enum(enum_value) => match &enum_value.sum_type {
      Some(enum_def) if enum_def.generics().is_empty() => Arc::new(CalcitTypeAnnotation::enum_type(enum_def.clone())),
      Some(enum_def) => Arc::new(CalcitTypeAnnotation::Enum(
        enum_def.clone(),
        Arc::new(infer_runtime_enum_applied_args(enum_def.as_ref(), enum_value)),
      )),
      None => DYNAMIC_TYPE.clone(),
    },
    Calcit::EnumDef(enum_def) => Arc::new(CalcitTypeAnnotation::EnumDef(enum_def.to_owned())),
    Calcit::Trait(definition) => Arc::new(CalcitTypeAnnotation::TraitDef(definition.clone())),
    Calcit::Import(import) => {
      CalcitTypeAnnotation::from_import(import, infer_runtime_value_type).unwrap_or_else(|| DYNAMIC_TYPE.clone())
    }
    _ => Arc::new(CalcitTypeAnnotation::from_calcit(value)),
  }
}

pub fn collect_runtime_type_bindings(value: &Calcit, expected: &CalcitTypeAnnotation, bindings: &mut TypeBindings) -> bool {
  let actual = infer_runtime_value_type(value);
  actual.as_ref().compatible_with_bindings(expected, bindings)
}

pub fn validate_runtime_generic_where_bounds(bindings: &TypeBindings, where_bounds: &[CalcitGenericBound]) -> Result<(), String> {
  for bound in where_bounds {
    let Some(actual_type) = bindings.get(&bound.name) else {
      continue;
    };
    if matches!(actual_type.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::DynFn) {
      continue;
    }

    let required = bound.as_type_annotation();
    if actual_type.as_ref().is_compatible_with(required.as_ref()) {
      continue;
    }

    return Err(format!(
      "generic '{}' is bound to `{}`, but it does not satisfy `{}`",
      source_type_variable(&bound.name),
      actual_type.to_brief_string(),
      required.to_brief_string()
    ));
  }

  Ok(())
}

/// Return a brief human-readable type name for a runtime `Calcit` value, used in error messages.
pub fn brief_type_of_value(value: &Calcit) -> &'static str {
  match value {
    Calcit::Nil => "nil",
    Calcit::Bool(_) => "bool",
    Calcit::Number(_) => "number",
    Calcit::Str(_) => "string",
    Calcit::Symbol { .. } | Calcit::Local { .. } | Calcit::Import { .. } => "symbol",
    Calcit::Tag(_) => "tag",
    Calcit::List(_) => "list",
    Calcit::Map(_) => "map",
    Calcit::Set(_) => "set",
    Calcit::Ref(..) => "ref",
    Calcit::Buffer(_) => "buffer",
    Calcit::BufList(_) => "buf-list",
    Calcit::CirruQuote(_) => "cirru-quote",
    Calcit::Enum(_) => "enum",
    Calcit::Struct(_) => "struct",
    Calcit::StructDef(_) => "struct-def",
    Calcit::EnumDef(_) => "enum-def",
    Calcit::UnionDef(_) => "union-def",
    Calcit::Fn { .. } | Calcit::Proc(_) => "fn",
    Calcit::Macro { .. } => "macro",
    Calcit::Syntax(..) => "syntax",
    Calcit::Method(..) => "method",
    Calcit::Trait(_) => "trait",
    Calcit::DynTrait(_) => "dyn-trait",
    Calcit::Impl(_) => "impl",
    Calcit::AnyBox(_) => "any-box",
    Calcit::AnyRef(reference) => {
      if is_native_ffi_resource_ref(reference) {
        "ffi-resource"
      } else if is_native_async_capability_ref(reference) {
        "native-async-capability"
      } else {
        "any-ref"
      }
    }
    _ => "unknown",
  }
}
