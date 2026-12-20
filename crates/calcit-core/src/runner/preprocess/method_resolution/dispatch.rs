use super::super::*;

/// Get the impl records from a type value
/// - If type_value is already a Struct, use it directly
/// - If type_value is a Tag, map to corresponding core impl list
/// - Otherwise return None
pub(in super::super) fn collect_impls_from_value(value: &Calcit) -> Option<Vec<Arc<CalcitImpl>>> {
  let resolve_impl = |value: &Calcit| -> Option<Arc<CalcitImpl>> {
    match value {
      Calcit::Impl(imp) => Some(imp.to_owned()),
      Calcit::Import(import) => match resolve_program_value_for_preprocess(&import.ns, &import.def, import.def_id) {
        Some(Calcit::Impl(imp)) => Some(imp),
        _ => None,
      },
      Calcit::Symbol { sym, info, .. } => match resolve_program_value_for_preprocess(&info.at_ns, sym, None) {
        Some(Calcit::Impl(imp)) => Some(imp),
        _ => None,
      },
      _ => None,
    }
  };

  match value {
    Calcit::Impl(_) | Calcit::Import(_) | Calcit::Symbol { .. } => resolve_impl(value).map(|imp| vec![imp]),
    Calcit::List(list) => {
      let mut impls: Vec<Arc<CalcitImpl>> = Vec::with_capacity(list.len());
      for item in list.iter() {
        let imp = resolve_impl(item)?;
        impls.push(imp);
      }
      Some(impls)
    }
    _ => None,
  }
}

pub(super) fn nominal_impl_tables(type_value: &CalcitTypeAnnotation) -> Option<(&'static str, Vec<Arc<CalcitImpl>>)> {
  if let CalcitTypeAnnotation::TypeRef(name, _) = type_value {
    let reference = name.trim_start_matches('\'').trim_start_matches(':');
    if let Some((ns, def)) = reference.rsplit_once('/') {
      match resolve_program_value_for_preprocess(ns, def, None) {
        Some(Calcit::StructDef(struct_def)) => {
          return Some(("&core-struct-impls", struct_def.impls.clone()));
        }
        Some(Calcit::EnumDef(enum_def)) => {
          return Some(("&core-enum-impls", enum_def.impls.clone()));
        }
        _ => {}
      }
    }
  }

  if let Some(struct_def) = type_value.resolve_to_struct() {
    return Some(("&core-struct-impls", struct_def.impls));
  }

  if let Some(enum_def) = type_value.resolve_to_enum() {
    return Some(("&core-enum-impls", enum_def.impls));
  }

  None
}

pub(in super::super) fn get_impls_from_type(type_value: &CalcitTypeAnnotation) -> Option<Vec<Arc<CalcitImpl>>> {
  if let Some((core, attached)) = nominal_impl_tables(type_value) {
    let mut impls: Vec<Arc<CalcitImpl>> = resolve_core_impls(core)
      .unwrap_or_default()
      .into_iter()
      .filter(|builtin| {
        let Some(builtin_origin) = builtin.origin() else {
          return true;
        };
        !attached
          .iter()
          .any(|custom| custom.origin().is_some_and(|origin| origin.has_same_origin(builtin_origin)))
      })
      .collect();
    impls.extend(attached);
    return Some(impls);
  }
  if let Some(class_symbol) = core_impl_list_symbol_from_type_annotation(type_value) {
    return match resolve_program_value_for_preprocess(calcit::CORE_NS, class_symbol, None) {
      Some(value) => collect_impls_from_value(&value),
      None => None,
    };
  }

  if let CalcitTypeAnnotation::TypeRef(name, _) = type_value {
    let reference = name.trim_start_matches('\'').trim_start_matches(':');
    if let Some((target_ns, target_def)) = reference.rsplit_once('/') {
      return match resolve_program_value_for_preprocess(target_ns, target_def, None) {
        Some(value) => collect_impls_from_value(&value),
        None => None,
      };
    }
  }

  None
}

/// Resolve core impl records from a symbol name in calcit.core
pub(in super::super) fn resolve_core_impls(symbol: &str) -> Option<Vec<Arc<CalcitImpl>>> {
  resolve_program_value_for_preprocess(calcit::CORE_NS, symbol, None).and_then(|v| collect_impls_from_value(&v))
}

/// Returns `true` only when `receiver_type` is concrete and its static impls prove `trait_def`.
/// Missing entries return `false` rather than asserting runtime absence, since a nominal
/// annotation need not enumerate every impl carried by a runtime value.
pub fn type_statically_implements_trait(receiver_type: &CalcitTypeAnnotation, trait_def: &CalcitTrait) -> bool {
  if matches!(
    receiver_type,
    CalcitTypeAnnotation::Dynamic
      | CalcitTypeAnnotation::DynFn
      | CalcitTypeAnnotation::TypeVar(_)
      | CalcitTypeAnnotation::TypeSlot(_)
      | CalcitTypeAnnotation::TraitSet(_)
      | CalcitTypeAnnotation::Nullable(_)
  ) || receiver_type.contains_type_var()
  {
    return false;
  }
  if let CalcitTypeAnnotation::DynTrait(dyn_trait) = receiver_type {
    return dyn_trait
      .normalized_reachable_traits()
      .is_ok_and(|reachable| reachable.iter().any(|t| t.as_ref() == trait_def));
  }
  get_impls_from_type(receiver_type).is_some_and(|impls| impls.iter().any(|imp| imp.implements_trait(trait_def)))
}

/// Return the sorted list of statically proven trait origin labels implemented
/// by a concrete builtin, nominal, or union type. Returns `None` for open,
/// dynamic, trait-typed, or unresolved annotations.
pub fn static_implemented_traits(receiver: &CalcitTypeAnnotation) -> Option<Vec<String>> {
  match receiver {
    CalcitTypeAnnotation::Dynamic
    | CalcitTypeAnnotation::JsObject
    | CalcitTypeAnnotation::TypeVar(_)
    | CalcitTypeAnnotation::DynTrait(_)
    | CalcitTypeAnnotation::TraitSet(_)
    | CalcitTypeAnnotation::TraitDef(_)
    | CalcitTypeAnnotation::ImplDef(_)
    | CalcitTypeAnnotation::OpenFamily(_) => return None,
    CalcitTypeAnnotation::TypeSlot(name) => {
      return calcit::resolve_type_slot(name).and_then(|bound| static_implemented_traits(bound.as_ref()));
    }
    _ => {}
  }

  if let CalcitTypeAnnotation::Union(union_def) = receiver {
    return Some(union_implemented_traits(union_def.as_ref()));
  }
  if let Some(union_def) = receiver.resolve_to_union() {
    return Some(union_implemented_traits(union_def.as_ref()));
  }

  let impls = get_impls_from_type(receiver)?;
  let mut traits = std::collections::BTreeSet::new();
  for imp in impls {
    let Some(origin) = imp.origin() else {
      continue;
    };
    if receiver.satisfies_trait_bound(origin.as_ref()) {
      traits.insert(origin.origin_label());
      if let Ok(reachable) = origin.normalized_reachable_traits() {
        for parent in reachable {
          if receiver.satisfies_trait_bound(parent.as_ref()) {
            traits.insert(parent.origin_label());
          }
        }
      }
    }
  }
  Some(traits.into_iter().collect())
}

fn union_implemented_traits(union_def: &calcit::CalcitUnionDef) -> Vec<String> {
  let members = union_def.members();
  let mut iter = members.iter();
  let Some(first) = iter.next() else {
    return vec![];
  };
  let Some(first_traits) = static_implemented_traits(first.as_ref()) else {
    return vec![];
  };
  let mut shared: std::collections::BTreeSet<String> = first_traits.into_iter().collect();
  for member in iter {
    let Some(member_traits) = static_implemented_traits(member.as_ref()) else {
      return vec![];
    };
    let member_set: std::collections::BTreeSet<String> = member_traits.into_iter().collect();
    shared.retain(|trait_name| member_set.contains(trait_name));
    if shared.is_empty() {
      break;
    }
  }
  shared.into_iter().collect()
}

pub(in super::super) fn trait_list_from_type(type_value: &CalcitTypeAnnotation) -> Option<Vec<Arc<CalcitTrait>>> {
  match type_value {
    CalcitTypeAnnotation::DynTrait(trait_def) => Some(vec![trait_def.to_owned()]),
    CalcitTypeAnnotation::TraitSet(traits) => Some(traits.as_ref().to_owned()),
    _ => None,
  }
}

/// A where-bound supplies dispatch capabilities without replacing its value type.
pub(in super::super) fn trait_list_for_receiver(
  type_value: &CalcitTypeAnnotation,
  scope: &ScopeTypes,
) -> Option<Vec<Arc<CalcitTrait>>> {
  trait_list_from_type(scope.generic_capability(type_value).map_or(type_value, AsRef::as_ref))
}

pub(in super::super) fn is_trait_annotation(type_value: &CalcitTypeAnnotation) -> bool {
  matches!(type_value, CalcitTypeAnnotation::TraitSet(_))
}

pub(in super::super) fn is_dynamic_annotation(type_value: &CalcitTypeAnnotation) -> bool {
  matches!(type_value, CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::DynFn)
}

#[derive(Debug, PartialEq)]
pub(in super::super) enum DynamicDispatchReceiverCause {
  MissingSchema,
  DynamicSchema,
  DynamicCallable,
  UnboundGeneric(Arc<str>),
  UnboundTypeSlot(Arc<str>),
  ExplicitJsFfiBoundary,
}

impl DynamicDispatchReceiverCause {
  pub(in super::super) fn label(&self) -> String {
    match self {
      Self::MissingSchema => "a missing static receiver schema".to_owned(),
      Self::DynamicSchema => "a receiver schema that resolves to Dynamic".to_owned(),
      Self::DynamicCallable => "a receiver schema that resolves to a dynamic callable".to_owned(),
      Self::UnboundGeneric(name) => format!(
        "unbound generic `'{}` without a trait constraint",
        crate::calcit::type_annotation::source_type_variable(name)
      ),
      Self::UnboundTypeSlot(name) => format!("unbound type slot `*{name}`"),
      Self::ExplicitJsFfiBoundary => "an explicit `:js-ffi` Dynamic boundary".to_owned(),
    }
  }

  pub(in super::super) fn migration(&self) -> &'static str {
    match self {
      Self::MissingSchema => "add a structured receiver schema or infer a concrete nominal type before method syntax",
      Self::DynamicSchema | Self::DynamicCallable => {
        "narrow or validate the receiver before method syntax, or isolate runtime lookup in a typed adapter"
      }
      Self::UnboundGeneric(_) => "add a trait `:where` bound or replace the erased generic with a concrete nominal type",
      Self::UnboundTypeSlot(_) => "bind the slot to a concrete type for this entry before method syntax",
      Self::ExplicitJsFfiBoundary => {
        "declare an external-object trait or convert the host value inside the narrow `:js-ffi` adapter before returning it"
      }
    }
  }
}

pub(in super::super) fn classify_dynamic_dispatch_receiver(
  type_value: Option<&CalcitTypeAnnotation>,
  inside_js_ffi_boundary: bool,
) -> Option<DynamicDispatchReceiverCause> {
  let Some(type_value) = type_value else {
    return Some(DynamicDispatchReceiverCause::MissingSchema);
  };
  match type_value {
    CalcitTypeAnnotation::Dynamic if inside_js_ffi_boundary => Some(DynamicDispatchReceiverCause::ExplicitJsFfiBoundary),
    CalcitTypeAnnotation::Dynamic => Some(DynamicDispatchReceiverCause::DynamicSchema),
    CalcitTypeAnnotation::DynFn => Some(DynamicDispatchReceiverCause::DynamicCallable),
    CalcitTypeAnnotation::TypeVar(name) => Some(DynamicDispatchReceiverCause::UnboundGeneric(name.clone())),
    CalcitTypeAnnotation::TypeSlot(name) => match calcit::resolve_type_slot(name) {
      Some(resolved) => classify_dynamic_dispatch_receiver(Some(resolved.as_ref()), inside_js_ffi_boundary),
      None => Some(DynamicDispatchReceiverCause::UnboundTypeSlot(name.clone())),
    },
    _ => None,
  }
}

pub(in super::super) fn dynamic_nominal_method_requirement(method_name: &str) -> Option<(&'static str, &'static str)> {
  match method_name {
    "some?" | "none?" | "unwrap" | "fold" => Some(("Option", "the matching `option:*` function")),
    "ok?" | "err?" | "map-err" => Some(("Result", "the matching `result:*` function")),
    "unwrap-or" | "and-then" | "or-else" => Some(("Option or Result", "the matching `option:*` or `result:*` function")),
    _ => None,
  }
}

/// Rank annotations by how much static information they erase. Root-level
/// dynamic callable/value types are weaker than an equally dynamic container,
/// because the latter still preserves useful shape information.
pub(in super::super) fn annotation_dynamic_weight(type_value: &CalcitTypeAnnotation) -> usize {
  match type_value {
    CalcitTypeAnnotation::Dynamic => 200,
    CalcitTypeAnnotation::DynFn => 100,
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Variadic(inner) => annotation_dynamic_weight(inner),
    CalcitTypeAnnotation::Map(key, value) => annotation_dynamic_weight(key) + annotation_dynamic_weight(value),
    CalcitTypeAnnotation::Fn(signature) => {
      signature.arg_types.iter().map(|arg| annotation_dynamic_weight(arg)).sum::<usize>()
        + signature.rest_type.as_ref().map_or(0, |rest| annotation_dynamic_weight(rest))
        + annotation_dynamic_weight(signature.return_type.as_ref())
    }
    CalcitTypeAnnotation::Struct(_, args)
    | CalcitTypeAnnotation::Enum(_, args)
    | CalcitTypeAnnotation::TypeRef(_, args)
    | CalcitTypeAnnotation::Tuple(args) => args.iter().map(|arg| annotation_dynamic_weight(arg)).sum(),
    _ => 0,
  }
}

#[derive(Debug)]
pub(in super::super) struct TraitMethodCandidate {
  pub(in super::super) trait_def: Arc<CalcitTrait>,
  pub(in super::super) method_type: Arc<CalcitTypeAnnotation>,
}

#[derive(Debug)]
pub(in super::super) enum TraitMethodResolution {
  Missing,
  Selected(TraitMethodCandidate),
  Ambiguous(Vec<TraitMethodCandidate>),
  Invalid(String),
}

/// Share the validated, origin-deduplicated trait closure between dispatch
/// selection and method discovery, preserving compatibility precedence.
pub(in super::super) fn reachable_dispatch_traits(traits: &[Arc<CalcitTrait>]) -> Result<Vec<Arc<CalcitTrait>>, String> {
  let mut reachable: Vec<Arc<CalcitTrait>> = vec![];
  for trait_def in traits.iter().rev() {
    trait_def.validate_reachable_method_schemas()?;
    let Ok(required) = trait_def.normalized_reachable_traits() else {
      unreachable!("schema validation already checked requires cycles")
    };
    for item in std::iter::once(trait_def.clone()).chain(required.into_iter().filter(|item| !item.has_same_origin(trait_def.as_ref())))
    {
      if !reachable.iter().any(|existing| existing.has_same_origin(item.as_ref())) {
        reachable.push(item);
      }
    }
  }
  Ok(reachable)
}

/// Resolve a trait-set method once for checking, callback inference and
/// diagnostics. Candidates are de-duplicated by nominal origin, never by the
/// short trait name. The vector remains in compatibility precedence order.
pub(in super::super) fn resolve_trait_method(traits: &[Arc<CalcitTrait>], method_name: &str) -> TraitMethodResolution {
  let reachable = match reachable_dispatch_traits(traits) {
    Ok(reachable) => reachable,
    Err(error) => return TraitMethodResolution::Invalid(error),
  };

  let mut candidates: Vec<TraitMethodCandidate> = vec![];
  for trait_def in reachable {
    let Some(method_idx) = trait_def.method_index(method_name) else {
      continue;
    };
    let Some(method_type) = trait_def.method_types.get(method_idx).cloned() else {
      return TraitMethodResolution::Invalid(format!(
        "trait {} method .{method_name} is missing signature metadata",
        trait_def.origin_label()
      ));
    };
    if candidates
      .iter()
      .any(|candidate| candidate.trait_def.has_same_origin(trait_def.as_ref()))
    {
      continue;
    }
    let method_type = resolve_trait_method_type(&trait_def, method_type);
    candidates.push(TraitMethodCandidate { trait_def, method_type });
  }
  match candidates.len() {
    0 => TraitMethodResolution::Missing,
    1 => TraitMethodResolution::Selected(candidates.remove(0)),
    _ => TraitMethodResolution::Ambiguous(candidates),
  }
}

pub(in super::super) fn selected_trait_method(traits: &[Arc<CalcitTrait>], method_name: &str) -> Option<TraitMethodCandidate> {
  match resolve_trait_method(traits, method_name) {
    TraitMethodResolution::Selected(candidate) => Some(candidate),
    TraitMethodResolution::Ambiguous(_) | TraitMethodResolution::Missing | TraitMethodResolution::Invalid(_) => None,
  }
}

#[derive(Debug)]
pub(in super::super) struct ImplMethodCandidate<'a> {
  pub(in super::super) impl_value: &'a Arc<CalcitImpl>,
  pub(in super::super) entry: &'a Calcit,
}

#[derive(Debug)]
pub(in super::super) enum ImplMethodResolution<'a> {
  Missing,
  Selected(ImplMethodCandidate<'a>),
  Ambiguous(Vec<ImplMethodCandidate<'a>>),
}

pub(in super::super) fn resolve_impl_method<'a>(
  type_ref: &CalcitTypeAnnotation,
  impls: &'a [Arc<CalcitImpl>],
  name: &str,
) -> ImplMethodResolution<'a> {
  let last_wins = core_impl_list_symbol_from_type_annotation(type_ref).is_none();
  let ordered: Box<dyn Iterator<Item = &'a Arc<CalcitImpl>>> = if last_wins {
    Box::new(impls.iter().rev())
  } else {
    Box::new(impls.iter())
  };
  let candidates: Vec<_> = ordered
    .filter_map(|impl_value| impl_value.get(name).map(|entry| ImplMethodCandidate { impl_value, entry }))
    .collect();
  // Core method tables have a fixed dispatch order for concrete built-in types.
  if let Some(candidate) = candidates.first()
    && is_builtin_method_candidate(type_ref, candidate)
  {
    return ImplMethodResolution::Selected(ImplMethodCandidate {
      impl_value: candidate.impl_value,
      entry: candidate.entry,
    });
  }
  if candidates.len() > 1
    && let Some(builtin) = candidates.iter().find(|candidate| is_builtin_method_candidate(type_ref, candidate))
    && candidates.iter().all(|candidate| is_core_table_candidate(type_ref, candidate))
  {
    return ImplMethodResolution::Selected(ImplMethodCandidate {
      impl_value: builtin.impl_value,
      entry: builtin.entry,
    });
  }
  match candidates.len() {
    0 => ImplMethodResolution::Missing,
    1 => ImplMethodResolution::Selected(candidates.into_iter().next().expect("checked one candidate")),
    _ => ImplMethodResolution::Ambiguous(candidates),
  }
}

fn is_core_table_candidate(type_ref: &CalcitTypeAnnotation, candidate: &ImplMethodCandidate<'_>) -> bool {
  let core_symbol = if type_ref.resolve_to_struct().is_some() {
    Some("&core-struct-impls")
  } else if type_ref.resolve_to_enum().is_some() {
    Some("&core-enum-impls")
  } else if let Some(schema) = type_ref.resolve_schema_alias() {
    return is_core_table_candidate(schema.as_ref(), candidate);
  } else {
    None
  };
  core_symbol.is_some_and(|symbol| {
    resolve_core_impls(symbol).is_some_and(|impls| {
      impls.iter().any(|builtin| {
        builtin.name() == candidate.impl_value.name()
          && Arc::ptr_eq(&builtin.fields, &candidate.impl_value.fields)
          && Arc::ptr_eq(&builtin.values, &candidate.impl_value.values)
      })
    })
  })
}

pub(in super::super) fn is_builtin_method_candidate(type_ref: &CalcitTypeAnnotation, candidate: &ImplMethodCandidate<'_>) -> bool {
  if type_ref.resolve_to_struct().is_some() {
    // Trust the actual core table, not a user-created bag with the same name.
    // Nominal user implementations still participate in normal resolution.
    return candidate.impl_value.is_inherent()
      && resolve_core_impls("&core-struct-impls").is_some_and(|impls| {
        impls.iter().any(|builtin| {
          builtin.name() == candidate.impl_value.name()
            && Arc::ptr_eq(&builtin.fields, &candidate.impl_value.fields)
            && Arc::ptr_eq(&builtin.values, &candidate.impl_value.values)
        })
      });
  }
  if type_ref.resolve_to_enum().is_some() {
    return candidate.impl_value.is_inherent()
      && resolve_core_impls("&core-enum-impls").is_some_and(|impls| {
        impls.iter().any(|builtin| {
          builtin.name() == candidate.impl_value.name()
            && Arc::ptr_eq(&builtin.fields, &candidate.impl_value.fields)
            && Arc::ptr_eq(&builtin.values, &candidate.impl_value.values)
        })
      });
  }
  if let Some(schema) = type_ref.resolve_schema_alias() {
    return is_builtin_method_candidate(schema.as_ref(), candidate);
  }
  let Some(expected_name) =
    core_impl_list_symbol_from_type_annotation(type_ref).and_then(CalcitTypeAnnotation::core_methods_symbol_for_impl_list)
  else {
    return false;
  };
  candidate.impl_value.is_inherent() && candidate.impl_value.name().ref_str() == expected_name
}

pub(in super::super) fn ambiguous_impl_method_error(
  method_name: &str,
  candidates: &[ImplMethodCandidate<'_>],
  call_stack: &CallStackList,
  location: Option<NodeLocation>,
) -> CalcitErr {
  let origins = candidates.iter().map(impl_candidate_origin).collect::<Vec<_>>();
  let duplicate_origin = candidates
    .first()
    .and_then(|candidate| candidate.impl_value.origin())
    .is_some_and(|first_origin| {
      candidates.iter().skip(1).all(|candidate| {
        candidate
          .impl_value
          .origin()
          .is_some_and(|origin| origin.has_same_origin(first_origin))
      })
    });
  let (code, detail) = if duplicate_origin {
    (
      "E_DUPLICATE_TRAIT_IMPL",
      "multiple implementations of the same nominal trait origin",
    )
  } else {
    ("E_AMBIGUOUS_TRAIT_METHOD", "multiple nominal trait origins")
  };
  CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!(
      "ambiguous strict method `.{method_name}` has {detail}: {}; use `&trait-call Trait :{method_name} receiver ...` when the origins differ, and remove duplicate impl attachments when they are the same",
      origins.join(", ")
    ),
    code,
    call_stack,
    location,
  )
}

pub(in super::super) fn impl_candidate_origin(candidate: &ImplMethodCandidate<'_>) -> String {
  candidate
    .impl_value
    .origin()
    .map(|origin| origin.origin_label())
    .unwrap_or_else(|| format!("<originless>/{}", candidate.impl_value.name()))
}

pub fn find_trait_field_type<'a>(
  traits: &'a [Arc<CalcitTrait>],
  field_name: &str,
) -> Option<(&'a CalcitTrait, &'a Arc<CalcitTypeAnnotation>)> {
  // Fields declared by required traits are visible on the child; the
  // declaration check keeps member names unique across the reachable set.
  fn search<'a>(
    trait_def: &'a CalcitTrait,
    field_name: &str,
    depth: usize,
  ) -> Option<(&'a CalcitTrait, &'a Arc<CalcitTypeAnnotation>)> {
    if let Some(field_idx) = trait_def.field_index(field_name)
      && let Some(field_type) = trait_def.method_types.get(field_idx)
    {
      return Some((trait_def, field_type));
    }
    if depth == 0 {
      return None;
    }
    trait_def
      .requires
      .iter()
      .find_map(|required| search(required.as_ref(), field_name, depth - 1))
  }
  traits.iter().rev().find_map(|trait_def| search(trait_def.as_ref(), field_name, 64))
}

pub(in super::super) fn collect_trait_method_names(traits: &[Arc<CalcitTrait>]) -> Vec<String> {
  let mut seen = std::collections::HashSet::new();
  let mut names = vec![];
  for trait_def in traits.iter().rev() {
    for (method, kind) in trait_def.methods.iter().zip(trait_def.member_kinds.iter()) {
      if *kind != CalcitTraitMemberKind::Method {
        continue;
      }
      let name = method.to_string();
      if seen.insert(name.clone()) {
        names.push(name);
      }
    }
  }
  names
}

#[inline]
pub(in super::super) fn core_impl_list_symbol_from_type_annotation(type_value: &CalcitTypeAnnotation) -> Option<&'static str> {
  type_value.core_impl_list_symbol()
}
