use super::*;

/// Guard declarations owned by the embedded core. User schemas are checked
/// against their bodies and published separately with the compiled definition.
pub(super) fn bundled_predicate_guards() -> &'static HashMap<String, Arc<CalcitTypeAnnotation>> {
  static GUARDS: LazyLock<HashMap<String, Arc<CalcitTypeAnnotation>>> = LazyLock::new(|| {
    let core = crate::load_core_snapshot().expect("embedded core snapshot");
    core.files[calcit::CORE_NS]
      .defs
      .iter()
      .filter_map(|(name, entry)| {
        let CalcitTypeAnnotation::Fn(signature) = entry.schema.as_ref() else {
          return None;
        };
        Some((name.clone(), signature.guard.clone()?))
      })
      .collect()
  });
  &GUARDS
}

/// Try to specialize a polymorphic core function call at compile time.
/// When the receiver's type is statically known, replaces the generic call
/// (e.g. `(count x)`) with a direct proc call (e.g. `(&list:count x)`),
/// eliminating runtime type-dispatch chains.
///
/// Two flavours of target:
///   * A built-in `CalcitProc` (the majority — `count`, `empty?`, `first`,
///     ...). The resulting head is a `Calcit::Proc`.
///   * A Calcit-level user definition in `calcit.core` (e.g. `&list:map`,
///     `&map:filter`, `&set:filter`). These are used for higher-order
///     collection ops that are written in Calcit itself. The resulting head
///     is a `Calcit::Import` pointing at the core def.
pub(super) fn try_specialize_polymorphic_call(
  fn_ns: &str,
  fn_def: &str,
  processed_args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
) -> Option<Calcit> {
  use CalcitProc::*;
  use CalcitTypeAnnotation as T;

  if fn_ns != calcit::CORE_NS {
    return None;
  }

  // Refuse to specialize calls *inside* the polymorphic dispatcher definitions
  // themselves (avoids cycles if someone adds `(map ...)` inside `&list:map`).
  if matches!(
    fn_def,
    "&list:map" | "&map:map" | "&set:map" | "&list:filter" | "&map:filter" | "&set:filter"
  ) {
    return None;
  }

  // Get receiver (first argument) and its type
  let receiver = processed_args.first()?;
  let receiver_type = CalcitTypeAnnotation::expand_value_type_aliases(&resolve_type_value(receiver, scope_types)?);

  // --- Type predicate folding: when the receiver's static type is known, we
  // can replace `(list? x)` / `(map? x)` / ... with a known Bool result. The
  // argument must still run: static kind evidence does not prove purity or
  // successful termination. Reuse executable sequencing without preprocessing
  // the already-processed argument a second time.
  //
  // We only fold the positive case (type is definitely the queried kind) to
  // keep the matrix small; negative folding would need to enumerate every
  // other variant of `CalcitTypeAnnotation`, which is fragile as the enum
  // grows. Leaving dynamic / unknown / mismatched cases to runtime is safe.
  if bundled_predicate_guards().get(fn_def).is_some_and(|guard| {
    let Calcit::Tag(kind) = guard.to_calcit() else {
      return false;
    };
    let kind = kind.ref_str();
    let actual_kind = match receiver_type.as_ref() {
      T::EnumValue(_) | T::Enum(_, _) => Some("enum"),
      T::StructValue(_) | T::Struct(_, _) => Some("struct"),
      T::StructDef(_) => Some("struct-def"),
      T::EnumDef(_) => Some("enum-def"),
      T::Fn(_) => Some("fn"),
      ty => ty.builtin_tag_name(),
    };
    // Preserve the set of predicates whose runtime calls can be elided.
    !matches!(kind, "symbol" | "cirru-quote" | "ref") && !matches!(receiver_type.as_ref(), T::Numeric(_)) && actual_kind == Some(kind)
  }) {
    // A local already contains an evaluated value. Reading it is inert and
    // must not force a statically specialized closure to escape in WASM.
    if matches!(receiver, Calcit::Local(_)) {
      return Some(Calcit::Bool(true));
    }
    return Some(generated_call(vec![
      Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from(file_ns)),
      Calcit::from(CalcitList::default()),
      receiver.clone(),
      Calcit::Bool(true),
    ]));
  }

  // --- Calcit-level (user def) specializations: higher-order collection ops ---
  let core_def_name = resolve_checked_call_contract(fn_ns, fn_def, processed_args, scope_types).and_then(|contract| {
    if let Some(CheckedCallLowering::CoreDef(def_name)) = contract.lowering {
      Some(def_name)
    } else {
      None
    }
  });
  if let Some(def_name) = core_def_name {
    let head = Calcit::Import(CalcitImport {
      ns: calcit::CORE_NS.into(),
      def: def_name.into(),
      info: Arc::new(ImportInfo::Core { at_ns: Arc::from(file_ns) }),
      def_id: Some(program::ensure_def_id(calcit::CORE_NS, def_name).0),
    });
    let mut items: Vec<Calcit> = Vec::with_capacity(processed_args.len() + 1);
    items.push(head);
    for arg in processed_args.iter() {
      items.push(arg.to_owned());
    }
    return Some(Calcit::from(items));
  }

  let proc = match (fn_def, receiver_type.as_ref()) {
    // count
    ("count", T::List(_)) => NativeListCount,
    ("count", T::Map(_, _)) => NativeMapCount,
    ("count", T::Set(_)) => NativeSetCount,
    ("count", T::String) => NativeStrCount,
    ("count", T::Buffer) => NativeBufferCount,
    ("count", T::EnumValue(_)) => NativeEnumCount,
    ("count", T::StructValue(_)) => NativeStructCount,
    // empty?
    ("empty?", T::List(_)) => NativeListEmpty,
    ("empty?", T::Map(_, _)) => NativeMapEmpty,
    ("empty?", T::Set(_)) => NativeSetEmpty,
    ("empty?", T::String) => NativeStrEmpty,
    // contains?
    ("contains?", T::Map(_, _)) => NativeMapContains,
    ("contains?", T::Set(_)) => NativeSetIncludes,
    ("contains?", T::StructValue(def))
      if !def.impls.iter().any(|imp| imp.get("contains?").is_some())
        && type_inference::expr_has_complete_impls(receiver, &receiver_type, scope_types) =>
    {
      NativeStructContains
    }
    // rest
    ("rest", T::List(_)) => NativeListRest,
    // assoc
    ("assoc", T::List(_)) => NativeListAssoc,
    ("assoc", T::Tuple(slots)) if T::homogeneous_tuple_item(slots).is_some() => NativeListAssoc,
    ("assoc", T::Map(_, _)) => NativeMapAssoc,
    ("assoc", T::EnumValue(_)) => NativeEnumAssoc,
    ("assoc", T::StructValue(_)) => NativeStructAssoc,
    // A nominal Struct reference is the same value family; lower it so the
    // field write is checked here instead of reaching the generic assoc.
    ("assoc", T::Struct(_, _) | T::TypeRef(_, _)) if receiver_type.resolve_to_struct().is_some() => NativeStructAssoc,
    // dissoc: a Map receiver with at least one key keeps its Map<K,V> contract,
    // and a List receiver keeps List<T> when its single index is a proven Number.
    // The zero-key, arity and non-Number index errors stay in the generic def.
    ("dissoc", T::Map(_, _)) if processed_args.len() >= 2 => NativeMapDissoc,
    ("dissoc", T::List(_))
      if processed_args.len() == 2
        && processed_args
          .get(1)
          .and_then(|index| resolve_type_value(index, scope_types))
          .is_some_and(|index_type| matches!(index_type.as_ref(), T::Number)) =>
    {
      NativeListDissoc
    }
    ("dissoc", T::Tuple(slots))
      if T::homogeneous_tuple_item(slots).is_some()
        && processed_args.len() == 2
        && processed_args
          .get(1)
          .and_then(|index| resolve_type_value(index, scope_types))
          .is_some_and(|index_type| matches!(index_type.as_ref(), T::Number)) =>
    {
      NativeListDissoc
    }
    // includes?
    ("includes?", T::List(_)) => NativeListIncludes,
    ("includes?", T::Map(_, _)) => NativeMapIncludes,
    ("includes?", T::Set(_)) => NativeSetIncludes,
    ("includes?", T::String) => NativeStrIncludes,
    // reverse (only list has a native proc)
    ("reverse", T::List(_)) => NativeListReverse,
    _ => return None,
  };

  // Build specialized call: (proc arg1 arg2 ...)
  let mut items: Vec<Calcit> = Vec::with_capacity(processed_args.len() + 1);
  items.push(Calcit::Proc(proc));
  for arg in processed_args.iter() {
    items.push(arg.to_owned());
  }
  Some(Calcit::from(items))
}

/// Preserve the selected trait origin when a generic receiver has a where-bound.
pub(super) fn qualify_trait_bound_method_call(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
) -> Option<Calcit> {
  let lowered = qualify_trait_bound_method_call_inner(head, args, scope_types, file_ns, def_name);
  if let Some(after) = &lowered {
    post_lowering::record_rewrite(
      post_lowering::RewriteOrigin::TraitCall,
      || {
        let mut call = vec![head.clone()];
        call.extend(args.iter().cloned());
        Calcit::from(call)
      },
      after,
      scope_types,
      None,
    );
  }
  lowered
}

pub(super) fn qualify_trait_bound_method_call_inner(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
) -> Option<Calcit> {
  let Calcit::Method(method_name, calcit::MethodKind::Invoke(inferred_receiver_type)) = head else {
    return None;
  };
  let receiver = args.first()?;
  let receiver_type = resolve_type_value(receiver, scope_types).unwrap_or_else(|| inferred_receiver_type.clone());
  let traits = trait_list_for_receiver(receiver_type.as_ref(), scope_types)?;
  let TraitMethodResolution::Selected(candidate) = resolve_trait_method(&traits, method_name.as_ref()) else {
    return None;
  };
  let trait_value = match candidate.trait_def.definition_ref.as_deref() {
    Some(definition_ref) => {
      let (ns, def) = definition_ref.split_once('/')?;
      let info = if ns == calcit::CORE_NS {
        calcit::ImportInfo::Core { at_ns: file_ns.into() }
      } else {
        calcit::ImportInfo::NsReferDef {
          at_ns: file_ns.into(),
          at_def: def_name.into(),
        }
      };
      Calcit::Import(CalcitImport {
        ns: ns.into(),
        def: def.into(),
        info: Arc::new(info),
        def_id: Some(program::ensure_def_id(ns, def).0),
      })
    }
    None if candidate.trait_def.runtime_id.is_some() => Calcit::Trait(candidate.trait_def.clone()),
    None => return None,
  };

  // The where-bound determines the method origin; receiver-only runtime lookup can pick a different trait.
  let mut items = Vec::with_capacity(args.len() + 2);
  items.push(trait_value);
  items.push(Calcit::Tag(cirru_edn::EdnTag::from(method_name.as_ref())));
  items.extend(args.iter().cloned());
  Some(build_inlined_call(
    Calcit::Proc(CalcitProc::NativeTraitCall),
    &CalcitList::from(items.as_slice()),
    scope_types,
    file_ns,
  ))
}

/// Resolve a typed receiver method to a direct callable when its implementation
/// can be selected without runtime dispatch.
pub(super) fn try_inline_method_call(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  call_info: &CallTypeCheckInfo<'_>,
  call_stack: &CallStackList,
) -> Result<Option<Calcit>, CalcitErr> {
  let file_ns = call_info.file_ns;
  match head {
    Calcit::Method(method_name, calcit::MethodKind::Invoke(type_value)) => {
      let mut resolved_type = type_value.clone();
      if matches!(**type_value, CalcitTypeAnnotation::Dynamic)
        && let Some(receiver) = args.first()
        && let Some(inferred) = resolve_type_value(receiver, scope_types)
        && !matches!(inferred.as_ref(), CalcitTypeAnnotation::Dynamic)
      {
        resolved_type = inferred;
      }
      if matches!(resolved_type.as_ref(), CalcitTypeAnnotation::Dynamic) {
        return Ok(None);
      }
      let type_ref = resolved_type.as_ref();
      let Some(impl_values) = get_impls_from_type(type_ref) else {
        return Ok(None);
      };
      let selected = match resolve_impl_method(type_ref, &impl_values, method_name.as_ref()) {
        ImplMethodResolution::Missing => return Ok(None),
        ImplMethodResolution::Selected(candidate) => candidate,
        ImplMethodResolution::Ambiguous(candidates) => {
          return Err(ambiguous_impl_method_error(
            method_name.as_ref(),
            &candidates,
            call_stack,
            head.get_location(),
          ));
        }
      };
      let impl_value = selected.impl_value;
      let method_entry = selected.entry;

      if let Some(callable_head) =
        pick_callable_from_method_entry(method_entry, impl_value, type_ref, method_name.as_ref(), file_ns, call_stack)?
      {
        let inlined = build_inlined_call(callable_head, args, scope_types, file_ns);
        post_lowering::record_rewrite(
          post_lowering::RewriteOrigin::MethodInline,
          || {
            let mut call = vec![head.clone()];
            call.extend(args.iter().cloned());
            Calcit::from(call)
          },
          &inlined,
          scope_types,
          preferred_source_call_location(call_info.call_location.clone(), call_stack),
        );
        return Ok(Some(inlined));
      }

      Ok(None)
    }
    _ => Ok(None),
  }
}

/// Lower explicit `(&trait-call trait :method receiver ...)` to a direct call
/// when the trait, method name, concrete receiver type, and unique matching impl
/// are all statically resolved at preprocess time.
pub(super) fn try_inline_trait_call(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  call_info: &CallTypeCheckInfo<'_>,
  call_stack: &CallStackList,
) -> Result<Option<Calcit>, CalcitErr> {
  if !matches!(head, Calcit::Proc(CalcitProc::NativeTraitCall)) || args.len() < 3 {
    return Ok(None);
  }
  let (Some(trait_expr), Some(Calcit::Tag(method_tag)), Some(receiver)) = (args.get(0), args.get(1), args.get(2)) else {
    return Ok(None);
  };
  let trait_def = match trait_expr {
    Calcit::Trait(definition) => definition.to_owned(),
    Calcit::Import(import) => match resolve_program_value_for_preprocess(&import.ns, &import.def, import.def_id) {
      Some(Calcit::Trait(definition)) => definition,
      _ => return Ok(None),
    },
    _ => return Ok(None),
  };
  let method_name = method_tag.ref_str();
  if !trait_def.has_method(method_name) {
    return Ok(None);
  }
  let Some(receiver_type) = resolve_type_value(receiver, scope_types) else {
    return Ok(None);
  };
  if matches!(
    receiver_type.as_ref(),
    CalcitTypeAnnotation::Dynamic
      | CalcitTypeAnnotation::Nullable(_, _)
      | CalcitTypeAnnotation::TypeVar(_)
      | CalcitTypeAnnotation::DynTrait(_)
      | CalcitTypeAnnotation::TraitSet(_)
      | CalcitTypeAnnotation::Trait(_)
      | CalcitTypeAnnotation::Never
  ) {
    return Ok(None);
  }
  let Some(impls) = get_impls_from_type(receiver_type.as_ref()) else {
    return Ok(None);
  };
  let matching = impls.iter().filter(|imp| imp.implements_trait(&trait_def)).collect::<Vec<_>>();
  let [selected] = matching.as_slice() else {
    return Ok(None);
  };
  let default_entry;
  let method_entry = if let Some(entry) = selected.get(method_name) {
    entry
  } else if let Some(default_fn) = trait_def.get_default(method_name) {
    default_entry = Calcit::Fn {
      id: Arc::from(format!("default:{}:{method_name}", trait_def.name.ref_str())),
      info: default_fn.clone(),
    };
    &default_entry
  } else {
    return Ok(None);
  };
  let file_ns = call_info.file_ns;
  let Some(callable_head) =
    pick_callable_from_method_entry(method_entry, selected, receiver_type.as_ref(), method_name, file_ns, call_stack)?
  else {
    return Ok(None);
  };
  let remaining: Vec<Calcit> = args.iter().skip(2).cloned().collect();
  let call_args = CalcitList::from(remaining.as_slice());
  let inlined = build_inlined_call(callable_head, &call_args, scope_types, file_ns);
  post_lowering::record_rewrite(
    post_lowering::RewriteOrigin::TraitCall,
    || {
      let mut call = vec![head.clone()];
      call.extend(args.iter().cloned());
      Calcit::from(call)
    },
    &inlined,
    scope_types,
    preferred_source_call_location(call_info.call_location.clone(), call_stack),
  );
  Ok(Some(inlined))
}

/// Convert a selected method entry into a stable direct-call head.
pub(super) fn pick_callable_from_method_entry(
  entry: &Calcit,
  impl_value: &CalcitImpl,
  receiver_type: &CalcitTypeAnnotation,
  method_name: &str,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<Option<Calcit>, CalcitErr> {
  match entry {
    // Avoid inlining Fn literals: JS codegen would embed large function bodies and lose closure semantics.
    Calcit::Import(..) | Calcit::Proc(..) | Calcit::Registered(..) | Calcit::Symbol { .. } => Ok(Some(entry.to_owned())),
    Calcit::Fn { info, .. }
      if info.def_ref.as_ref().is_some_and(|def_ref| {
        !def_ref.is_macro_gen
          && (program::has_def_code(def_ref.def_ns.as_ref(), def_ref.def_name.as_ref())
            || program::lookup_compiled_def(def_ref.def_ns.as_ref(), def_ref.def_name.as_ref()).is_some())
      }) =>
    {
      let def_ref = info
        .def_ref
        .as_ref()
        .expect("guarded function entry must retain its source definition reference");
      let import_info = if def_ref.def_ns.as_ref() == calcit::CORE_NS {
        ImportInfo::Core { at_ns: Arc::from(file_ns) }
      } else if def_ref.def_ns.as_ref() == file_ns {
        ImportInfo::SameFile {
          at_def: def_ref.def_name.clone(),
        }
      } else {
        ImportInfo::NsReferDef {
          at_ns: Arc::from(file_ns),
          at_def: def_ref.def_name.clone(),
        }
      };
      Ok(Some(Calcit::Import(CalcitImport {
        ns: def_ref.def_ns.clone(),
        def: def_ref.def_name.clone(),
        info: Arc::new(import_info),
        def_id: Some(program::ensure_def_id(def_ref.def_ns.as_ref(), def_ref.def_name.as_ref()).0),
      })))
    }
    Calcit::Fn { info, .. } if info.scope.is_empty() && nominal_callable_scope_name(receiver_type, info.def_ns.as_ref()).is_some() => {
      synthesize_nominal_impl_callable(info, impl_value, receiver_type, method_name, file_ns, call_stack)
    }
    // A closure that captures lexical state cannot be promoted to a top-level
    // callable without changing its semantics. It remains on the explicit
    // runtime dispatch path until closure conversion is modeled separately.
    _ => Ok(None),
  }
}

/// Resolve checked runtime dispatch through a fixed builtin method table, or
/// a nominal receiver whose actual value proves its attached implementations.
pub fn resolve_runtime_method_callable(
  receiver_type: &CalcitTypeAnnotation,
  exact_impls: bool,
  method_name: &str,
  file_ns: &str,
) -> Result<Option<Calcit>, String> {
  // Container payload variables do not change a builtin's method table. A
  // nullable contract may also hold nil, so it cannot select the inner table.
  let fixed_builtin = !matches!(receiver_type, CalcitTypeAnnotation::Nullable(_, _))
    && core_impl_list_symbol_from_type_annotation(receiver_type).is_some();
  let nominal = receiver_type.resolve_to_enum().is_some() || receiver_type.resolve_to_struct().is_some();
  if !fixed_builtin && !(nominal && exact_impls) {
    return Ok(None);
  }
  let Some(impls) = get_impls_from_type(receiver_type) else {
    return Ok(None);
  };
  // Ambiguous method names across nominal traits on a receiver must fail consistently across backends
  // instead of silently choosing the first attached implementation.
  let selected = match resolve_impl_method(receiver_type, &impls, method_name) {
    ImplMethodResolution::Selected(candidate) => candidate,
    ImplMethodResolution::Ambiguous(candidates) => {
      return Err(ambiguous_impl_method_error(method_name, &candidates, &CallStackList::default(), None).to_string());
    }
    ImplMethodResolution::Missing => return Ok(None),
  };
  if let Calcit::Fn { info, .. } = selected.entry {
    if !info.scope.is_empty() {
      return Err(format!("selected .{method_name} implementation captures lexical state"));
    }
    // A backend can inline this already-compiled closed body without adding
    // a synthetic definition after its function table has been assembled.
    return Ok(Some(selected.entry.clone()));
  }
  pick_callable_from_method_entry(
    selected.entry,
    selected.impl_value,
    receiver_type,
    method_name,
    file_ns,
    &CallStackList::default(),
  )
  .map_err(|error| error.to_string())?
  .map(Some)
  .ok_or_else(|| format!("selected .{method_name} implementation is not a static callable"))
}

/// Select a direct target for a trait call whose receiver type is proven at a
/// static backend call site. The trait identity, not only the method name, is
/// part of the dispatch evidence.
pub fn resolve_static_trait_callable(
  trait_expr: &Calcit,
  method_name: &str,
  receiver_type: &CalcitTypeAnnotation,
  file_ns: &str,
) -> Result<Calcit, String> {
  let trait_def = match trait_expr {
    Calcit::Trait(definition) => definition.to_owned(),
    Calcit::Import(import) => match resolve_program_value_for_preprocess(&import.ns, &import.def, import.def_id) {
      Some(Calcit::Trait(definition)) => definition,
      _ => return Err(format!("trait `{}/{}` is not a resolved trait definition", import.ns, import.def)),
    },
    _ => return Err("trait call requires a statically resolved trait definition".into()),
  };
  if !trait_def.has_method(method_name) {
    return Err(format!("trait {} does not define .{method_name}", trait_def.origin_label()));
  }
  let impls = get_impls_from_type(receiver_type).ok_or_else(|| {
    format!(
      "no static implementations are available for receiver `{}`",
      receiver_type.describe()
    )
  })?;
  let matching = impls.iter().filter(|imp| imp.implements_trait(&trait_def)).collect::<Vec<_>>();
  let selected = match matching.as_slice() {
    [selected] => *selected,
    [] => {
      return Err(format!(
        "no implementation of {} is available for `{}`",
        trait_def.origin_label(),
        receiver_type.describe()
      ));
    }
    _ => {
      return Err(format!(
        "multiple implementations of {} are available for `{}`",
        trait_def.origin_label(),
        receiver_type.describe()
      ));
    }
  };
  let Some(entry) = selected.get(method_name) else {
    if let Some(default_fn) = trait_def.get_default(method_name) {
      return Ok(Calcit::Fn {
        id: Arc::from(format!("default:{}:{method_name}", trait_def.name.ref_str())),
        info: default_fn.clone(),
      });
    }
    return Err(format!(
      "implementation of {} has no .{method_name} target",
      trait_def.origin_label()
    ));
  };
  if let Calcit::Fn { info, .. } = entry
    && info.scope.is_empty()
  {
    // Backends can use this checked body directly; synthesizing another
    // definition here is too late for an already-frozen function table.
    return Ok(entry.clone());
  }
  pick_callable_from_method_entry(entry, selected, receiver_type, method_name, file_ns, &CallStackList::default())
    .map_err(|error| error.to_string())?
    .ok_or_else(|| {
      format!(
        "implementation of {} .{method_name} is not a static callable",
        trait_def.origin_label()
      )
    })
}

/// Derive the lowercase internal `&scope:name` scope from a nominal receiver.
pub(super) fn nominal_callable_scope_name(receiver_type: &CalcitTypeAnnotation, target_ns: &str) -> Option<String> {
  let raw_name = match receiver_type {
    CalcitTypeAnnotation::TypeRef(path, _) => match path.rsplit_once('/') {
      Some((type_ns, name)) if type_ns != target_ns => format!("{type_ns}/{name}"),
      Some((_, name)) => name.to_owned(),
      None => path.to_string(),
    },
    CalcitTypeAnnotation::Struct(definition, _) | CalcitTypeAnnotation::StructValue(definition) => definition.name.ref_str().to_owned(),
    CalcitTypeAnnotation::Enum(definition, _) | CalcitTypeAnnotation::EnumValue(definition) => definition.name().ref_str().to_owned(),
    CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred) => return nominal_callable_scope_name(inner.as_ref(), target_ns),
    _ => return None,
  };

  let mut normalized = String::with_capacity(raw_name.len());
  let mut previous_was_lower_or_digit = false;
  let mut previous_was_separator = false;
  for ch in raw_name.trim_start_matches(['\'', ':', '&']).chars() {
    if ch.is_ascii_uppercase() {
      if previous_was_lower_or_digit && !previous_was_separator {
        normalized.push('-');
      }
      normalized.push(ch.to_ascii_lowercase());
      previous_was_lower_or_digit = false;
      previous_was_separator = false;
    } else if ch.is_ascii_alphanumeric() || matches!(ch, '?' | '!') {
      normalized.push(ch.to_ascii_lowercase());
      previous_was_lower_or_digit = ch.is_ascii_lowercase() || ch.is_ascii_digit();
      previous_was_separator = false;
    } else if !previous_was_separator && !normalized.is_empty() {
      normalized.push('-');
      previous_was_lower_or_digit = false;
      previous_was_separator = true;
    }
  }
  while normalized.ends_with('-') {
    normalized.pop();
  }
  (!normalized.is_empty()).then_some(normalized)
}

/// Prefer the originating trait contract, then fall back to the evaluated Fn metadata.
fn substitute_impl_assoc_types(ty: &Arc<CalcitTypeAnnotation>, impl_value: &CalcitImpl) -> Arc<CalcitTypeAnnotation> {
  use CalcitTypeAnnotation as T;
  match ty.as_ref() {
    T::AssocType(base, assoc) if matches!(base.as_ref(), T::TypeVar(name) if name.trim_start_matches('\'') == "Self") => {
      impl_value.associated_type(assoc.ref_str()).cloned().unwrap_or_else(|| ty.clone())
    }
    T::List(inner) => Arc::new(T::List(substitute_impl_assoc_types(inner, impl_value))),
    T::Set(inner) => Arc::new(T::Set(substitute_impl_assoc_types(inner, impl_value))),
    T::Ref(inner, open_reason) => Arc::new(T::Ref(substitute_impl_assoc_types(inner, impl_value), *open_reason)),
    T::Nullable(inner, origin) => Arc::new(T::Nullable(substitute_impl_assoc_types(inner, impl_value), *origin)),
    T::Variadic(inner) => Arc::new(T::Variadic(substitute_impl_assoc_types(inner, impl_value))),
    T::Map(k, v) => Arc::new(T::Map(
      substitute_impl_assoc_types(k, impl_value),
      substitute_impl_assoc_types(v, impl_value),
    )),
    T::Tuple(items) => Arc::new(T::Tuple(Arc::new(
      items.iter().map(|item| substitute_impl_assoc_types(item, impl_value)).collect(),
    ))),
    T::TypeRef(name, args) if !args.is_empty() => Arc::new(T::TypeRef(
      name.clone(),
      Arc::new(args.iter().map(|arg| substitute_impl_assoc_types(arg, impl_value)).collect()),
    )),
    T::Struct(def, args) if !args.is_empty() => Arc::new(T::Struct(
      def.clone(),
      Arc::new(args.iter().map(|arg| substitute_impl_assoc_types(arg, impl_value)).collect()),
    )),
    T::Enum(def, args) if !args.is_empty() => Arc::new(T::Enum(
      def.clone(),
      Arc::new(args.iter().map(|arg| substitute_impl_assoc_types(arg, impl_value)).collect()),
    )),
    T::Fn(fn_annot) => {
      let mut updated = (**fn_annot).clone();
      updated.arg_types = fn_annot
        .arg_types
        .iter()
        .map(|arg| substitute_impl_assoc_types(arg, impl_value))
        .collect();
      updated.rest_type = fn_annot.rest_type.as_ref().map(|r| substitute_impl_assoc_types(r, impl_value));
      updated.return_type = substitute_impl_assoc_types(&fn_annot.return_type, impl_value);
      Arc::new(T::Fn(Arc::new(updated)))
    }
    _ => ty.clone(),
  }
}

pub(super) fn impl_method_schema(impl_value: &CalcitImpl, method_name: &str, fallback: &CalcitFn) -> Arc<CalcitTypeAnnotation> {
  if let Some(trait_def) = impl_value.origin()
    && let Some(method_idx) = trait_def.method_index(method_name)
    && let Some(method_type) = trait_def.method_types.get(method_idx)
  {
    if !impl_value.associated_types.is_empty() {
      return substitute_impl_assoc_types(method_type, impl_value);
    }
    return method_type.clone();
  }
  Arc::new(CalcitTypeAnnotation::from_calcit_fn(fallback))
}

/// Rebuild compiler-owned function parameters while preserving markers and type evidence.
pub(super) fn synthetic_fn_args(info: &CalcitFn, schema: &CalcitTypeAnnotation, synthetic_name: &str) -> Calcit {
  let schema_args = schema.resolve_to_fn().map(|annotation| annotation.arg_types.clone());
  let mut parameter_index = 0usize;
  let mut nodes = vec![];
  let mut push_local = |idx: u16, nodes: &mut Vec<Calcit>| {
    let type_info = schema_args
      .as_ref()
      .and_then(|types| types.get(parameter_index))
      .cloned()
      .or_else(|| info.arg_types.get(parameter_index).cloned())
      .unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone());
    parameter_index += 1;
    nodes.push(Calcit::Local(CalcitLocal {
      idx,
      sym: Arc::from(CalcitLocal::read_name(idx)),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: info.def_ns.clone(),
        at_def: Arc::from(synthetic_name),
      }),
      location: None,
      type_info,
    }));
  };

  match info.args.as_ref() {
    CalcitFnArgs::Args(indices) => {
      for idx in indices {
        push_local(*idx, &mut nodes);
      }
    }
    CalcitFnArgs::MarkedArgs(labels) => {
      for label in labels {
        match label {
          CalcitArgLabel::Idx(idx) => push_local(*idx, &mut nodes),
          CalcitArgLabel::RestMark => nodes.push(Calcit::Syntax(CalcitSyntax::ArgSpread, info.def_ns.clone())),
        }
      }
    }
  }
  Calcit::from(CalcitList::from(nodes.as_slice()))
}

/// Resolve the stable impl source identity and every callable invalidation owner.
pub(super) fn nominal_callable_owner_deps(
  target_ns: &str,
  impl_value: &CalcitImpl,
  receiver_type: &CalcitTypeAnnotation,
) -> (Option<Arc<str>>, Vec<program::DefId>) {
  let impl_owner = program::find_source_def_for_runtime_value(target_ns, &Calcit::Impl(Arc::new(impl_value.clone())));
  let mut deps = vec![];
  if let Some(owner_def) = &impl_owner {
    deps.push(program::ensure_def_id(target_ns, owner_def.as_ref()));
  }
  if let Some(origin_ref) = impl_value.origin().and_then(|origin| origin.definition_ref.as_deref())
    && let Some((trait_ns, trait_def)) = origin_ref.rsplit_once('/')
    && program::has_def_code(trait_ns, trait_def)
  {
    // Defaults and method schemas belong to the nominal trait definition.
    // Keeping this edge invalidates a synthesized direct callable when either
    // changes during incremental compilation or hot reload.
    deps.push(program::ensure_def_id(trait_ns, trait_def));
  }

  let type_ref = match receiver_type {
    CalcitTypeAnnotation::TypeRef(path, _) => Some(path.as_ref()),
    CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred) => {
      return nominal_callable_owner_deps(target_ns, impl_value, inner.as_ref());
    }
    _ => None,
  };
  if let Some(path) = type_ref {
    let stripped = path.trim_start_matches(['\'', ':']);
    let (type_ns, type_def) = stripped.rsplit_once('/').unwrap_or((target_ns, stripped));
    if program::has_def_code(type_ns, type_def) {
      deps.push(program::ensure_def_id(type_ns, type_def));
    }
  }
  deps.sort();
  deps.dedup();
  (impl_owner, deps)
}

/// Materialize a capture-free anonymous impl method as a deterministic compiled definition.
pub(super) fn synthesize_nominal_impl_callable(
  info: &CalcitFn,
  impl_value: &CalcitImpl,
  receiver_type: &CalcitTypeAnnotation,
  method_name: &str,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<Option<Calcit>, CalcitErr> {
  let target_ns = info.def_ns.as_ref();
  let Some(scope_name) = nominal_callable_scope_name(receiver_type, target_ns) else {
    return Ok(None);
  };
  let method_segment = method_name.to_ascii_lowercase();

  // A cacheable compiler-owned symbol must have at least one source owner.
  // Otherwise retain runtime method dispatch so no stale generated definition
  // can survive a source edit without an invalidation edge.
  let (impl_owner, owner_deps) = nominal_callable_owner_deps(target_ns, impl_value, receiver_type);
  if owner_deps.is_empty() {
    return Ok(None);
  }

  let mut synthetic_name = format!("&{scope_name}:{method_segment}");
  if let Some(owner) = impl_owner.as_deref() {
    // Independent impl aliases of one nominal type must not share a callable.
    // Encode losslessly: source owners may differ only in case or punctuation.
    // The target namespace already scopes this source definition identity.
    const HEX: &[u8; 16] = b"0123456789abcdef";
    synthetic_name.push_str(":impl-");
    for byte in owner.bytes() {
      synthetic_name.push(HEX[(byte >> 4) as usize] as char);
      synthetic_name.push(HEX[(byte & 0xf) as usize] as char);
    }
  }

  if program::has_def_code(target_ns, &synthetic_name) {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "generated impl callable `{target_ns}/{synthetic_name}` conflicts with a source definition; use that named callable directly in the impl or rename the conflicting internal definition"
      ),
      "E_IMPL_CALLABLE_SYMBOL_COLLISION",
      call_stack,
      None,
    ));
  }

  let schema = impl_method_schema(impl_value, method_name, info);
  let mut nodes = vec![
    Calcit::Syntax(CalcitSyntax::Defn, info.def_ns.clone()),
    Calcit::Symbol {
      sym: Arc::from(synthetic_name.as_str()),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: info.def_ns.clone(),
        at_def: Arc::from(synthetic_name.as_str()),
      }),
      location: None,
    },
    synthetic_fn_args(info, schema.as_ref(), &synthetic_name),
  ];
  nodes.extend(info.body.iter().cloned());
  let preprocessed_code = Calcit::from(CalcitList::from(nodes.as_slice()));
  if let Some(existing) = program::lookup_compiled_def(target_ns, &synthetic_name)
    && (existing.preprocessed_code != preprocessed_code || existing.schema != schema)
  {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "generated impl callable `{target_ns}/{synthetic_name}` collides with a different generated definition; rename one nominal type or provide an explicit named callable"
      ),
      "E_IMPL_CALLABLE_GENERATED_COLLISION",
      call_stack,
      None,
    ));
  }
  let mut deps = program::collect_compiled_deps(&preprocessed_code);
  deps.extend(owner_deps);
  deps.sort();
  deps.dedup();
  program::store_compiled_output(
    target_ns,
    &synthetic_name,
    program::CompiledDefPayload {
      version_id: 0,
      preprocessed_code: preprocessed_code.clone(),
      codegen_form: preprocessed_code,
      deps,
      type_summary: Some(Arc::from(schema.to_brief_string())),
      source_code: None,
      schema,
      proven_guard: None,
      synthesized_impl: Some(program::SynthesizedImplMeta {
        method_name: Arc::from(method_name),
        impl_owner,
      }),
      doc: Arc::from(format!(
        "Compiler-generated direct callable for nominal method `.{method_name}` from impl `{}`.",
        impl_value.name()
      )),
      examples: vec![],
    },
  );
  // The generated callable has no source code to re-prove. It was produced
  // from the impl body in this pass, so an assertion audit must reuse it
  // instead of looking it up as a missing definition (#2598).
  mark_audit_proven(target_ns, &synthetic_name);

  let def_id = program::ensure_def_id(target_ns, &synthetic_name).0;
  let info = if target_ns == file_ns {
    ImportInfo::SameFile {
      at_def: Arc::from(synthetic_name.as_str()),
    }
  } else {
    ImportInfo::NsReferDef {
      at_ns: Arc::from(file_ns),
      at_def: Arc::from(synthetic_name.as_str()),
    }
  };
  Ok(Some(Calcit::Import(CalcitImport {
    ns: Arc::from(target_ns),
    def: Arc::from(synthetic_name),
    info: Arc::new(info),
    def_id: Some(def_id),
  })))
}

/// Normalize only literal field names, preserving all argument evaluation.
pub(super) fn static_struct_field_tag(field: &Calcit) -> Option<EdnTag> {
  match field {
    Calcit::Tag(tag) => Some(tag.to_owned()),
    Calcit::Str(name) => Some(EdnTag::from(name.as_ref())),
    _ => None,
  }
}

/// Share static field lowering between direct/core calls and resolved methods.
pub(super) fn lower_static_struct_assoc(head: &Calcit, args: &CalcitList, scope_types: &ScopeTypes) -> Option<Vec<Calcit>> {
  if !matches!(head, Calcit::Proc(CalcitProc::NativeStructAssoc)) || args.len() != 3 {
    return None;
  }
  let receiver = args.first()?;
  let field = static_struct_field_tag(args.get(1)?)?;
  let receiver_type = resolve_type_value(receiver, scope_types)?;
  let definition = receiver_type.resolve_to_struct()?;
  let index = definition.index_of(field.ref_str())?;
  Some(vec![
    Calcit::Proc(CalcitProc::NativeStructAssocAt),
    receiver.to_owned(),
    Calcit::Number(index as f64),
    Calcit::Tag(field),
    args.get(2)?.to_owned(),
  ])
}

pub(super) fn build_inlined_call(callable_head: Calcit, args: &CalcitList, scope_types: &ScopeTypes, file_ns: &str) -> Calcit {
  // Static target selection must retain ordinary argument expansion before
  // execution; a raw `&` in a direct call is otherwise just another value.
  if args.iter().any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _))) {
    let mut call_nodes = vec![Calcit::Syntax(CalcitSyntax::CallSpread, Arc::from(file_ns)), callable_head];
    call_nodes.extend(args.iter().cloned());
    return Calcit::from(call_nodes);
  }
  if let Some(indexed_call) = lower_static_struct_assoc(&callable_head, args, scope_types) {
    return Calcit::from(indexed_call);
  }
  let mut call_nodes: Vec<Calcit> = Vec::with_capacity(args.len() + 1);
  call_nodes.push(callable_head);
  for item in args.iter() {
    call_nodes.push(item.to_owned());
  }
  let kind = classify_number_binary_call(&call_nodes[0], &call_nodes[1..], scope_types);
  Calcit::from(CalcitList::executable(call_nodes, kind))
}

/// Method names removed in 0.29.0 whose old behaviour is easy to mistake for the
/// obvious one. Returns the migration guidance for a receiver that used to
/// resolve the name through its core method table.
pub(super) fn retired_method_migration(receiver: &CalcitTypeAnnotation, method_name: &str) -> Option<&'static str> {
  use CalcitTypeAnnotation as T;
  match (receiver, method_name) {
    (T::List(_), "join") => {
      Some("`.join` returned a List with the separator inserted; use `.intersperse` for that List, or `.join-string` to build a String")
    }
    (T::Map(_, _), "values") => Some(
      "`.values` returned the de-duplicated values as a Set; use `.distinct-values` for that Set (the function form is `distinct-values`)",
    ),
    (T::List(_), "contains?") => {
      Some("`.contains?` checked a List position, not an element; use `.contains-index?` for a position or `.includes?` for an element")
    }
    (T::String, "contains?") => Some(
      "`.contains?` checked a String scalar position, not a substring; use `.contains-index?` for a position or `.includes?` for a substring",
    ),
    (T::Number, "round?") => {
      Some("`.round?` was a same-implementation alias; use `.integer?` (the function `round?` was removed in 0.31.0; use `integer?`)")
    }
    (T::List(_), "reduce") => Some("`.reduce` was a same-implementation alias; use `.fold`"),
    (T::List(_), "bind") => Some("`.bind` was a same-implementation alias; use `.flat-map`"),
    (T::List(_), "join-str") => Some("`.join-str` was a same-implementation alias; use `.join-string`"),
    (T::List(_), "nth") => Some("`.nth` was a same-implementation alias; use `.get`, which returns Option<T>"),
    (T::Map(_, _), "mappend") => Some("`.mappend` was a same-implementation alias; use `.merge`"),
    (T::Map(_, _), "map-kv") => Some(
      "`.map-kv` was removed in 0.41.0; use `.filter-map-kv` and return `MapEntryDecision :keep key value` or `MapEntryDecision :drop` from the callback",
    ),
    (T::List(_), "add") => Some("`.add` was a single-item alias of `.append`; use `.append` (or `.concat` to join two Lists)"),
    (T::List(_) | T::Map(_, _) | T::Set(_), "count") => Some("`.count` was a same-implementation alias; use `.len`"),
    (T::Map(_, _), "add") => Some(
      "`.add` took a two-item List entry and only checked its length; use `.assoc` with a separate key and value, which checks both types",
    ),
    (T::Set(_), "add") => Some("`.add` was a same-implementation alias; use `.include`"),
    (T::Set(_), "mappend") => Some("`.mappend` was a same-implementation alias; use `.union`"),
    (T::Map(_, _), "contains?") => {
      Some("`.contains?` checked a Map key; use `.contains-key?` (the function `contains?` still accepts a Map)")
    }
    (T::Map(_, _), "includes?") => Some("`.includes?` checked a Map value, not a key; use `.contains-value?`"),
    (T::Set(_), "contains?") => {
      Some("`.contains?` was a same-implementation alias; use `.includes?` (the function `contains?` still accepts a Set)")
    }
    (T::String, "count") => Some(
      "`.count` was a same-implementation alias; use `.len`, which also counts Unicode scalars (the function `count` still accepts a String)",
    ),
    (T::String, "parse-json") => Some(
      "`.parse-json` returned open `Result<Dynamic, String>` and was removed in 0.62.0; use `json:parse` (Result<JsonValue, String>) with `try-decode-map-as` / `decode-map-as`",
    ),
    (T::String, "parse-cirru-edn") => Some(
      "`.parse-cirru-edn` returned open `Result<Dynamic, String>` and was removed in 0.62.0; use `edn:parse` (Result<EdnValue, String>) or typed `try-parse-cirru-edn-as` / `parse-cirru-edn-as`",
    ),
    _ => retired_core_struct_method_migration(receiver, method_name),
  }
}

/// Report a retired method before its arguments are checked, in every type
/// mode, so a callback written for the old method cannot fail first. Both the
/// postfix and the prefix method forms share this guard.
pub(super) fn reject_retired_method_call(
  receiver: &CalcitTypeAnnotation,
  method_name: &str,
  call_stack: &CallStackList,
  location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  // A method the receiver's impl table still provides, or one a core trait
  // still reaches, is not retired for this receiver.
  let expected = format!(".{method_name}");
  if retired_trait_reachable_method_migration(receiver, method_name).is_some()
    || static_method_descriptors(receiver).is_some_and(|methods| methods.iter().any(|method| method.name == expected))
  {
    return Ok(());
  }
  let Some(migration) = retired_method_migration(receiver, method_name) else {
    return Ok(());
  };
  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!("method `.{method_name}` for {} was retired: {migration}", describe_type(receiver)),
    "E_RETIRED_METHOD",
    call_stack,
    location,
  ))
}

/// Retired inherent methods that a core trait impl still provides for the same
/// receiver. A direct call on a concrete receiver reports the migration, while
/// trait-bound calls and the prefix function keep dispatching through the impl.
pub(super) fn retired_trait_reachable_method_migration(receiver: &CalcitTypeAnnotation, method_name: &str) -> Option<&'static str> {
  match (receiver, method_name) {
    (
      CalcitTypeAnnotation::String | CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Map(_, _) | CalcitTypeAnnotation::Set(_),
      "count",
    )
    | (CalcitTypeAnnotation::List(_), "add" | "nth") => retired_method_migration(receiver, method_name),
    _ => None,
  }
}

/// Same-implementation effect aliases removed from core nominal structs in 0.29.0.
pub(super) fn retired_core_struct_method_migration(receiver: &CalcitTypeAnnotation, method_name: &str) -> Option<&'static str> {
  let is_core = |name: &str| {
    let qualified = format!("calcit.core/{name}");
    if let CalcitTypeAnnotation::TypeRef(type_name, _) = receiver {
      return type_name.as_ref() == qualified;
    }
    receiver.resolve_to_struct().is_some_and(|base| {
      base.definition_ref.as_deref() == Some(qualified.as_str()) || (base.definition_ref.is_none() && base.name.ref_str() == name)
    })
  };
  match method_name {
    "write-text" if is_core("FsPath") => Some("`.write-text` was a same-implementation alias; use `.write-text!`"),
    "resolve" if is_core("FfiResponse") => Some("`.resolve` was a same-implementation alias; use `.resolve!`"),
    "reject" if is_core("FfiResponse") => Some("`.reject` was a same-implementation alias; use `.reject!`"),
    "cancel" if is_core("FfiTask") => Some("`.cancel` was a same-implementation alias; use `.cancel!`"),
    "cancel-with" if is_core("FfiTask") => Some("`.cancel-with` was a same-implementation alias; use `.cancel-with!`"),
    _ => None,
  }
}

pub(super) fn append_string_method_receiver_hint(mut message: String, method_name: &str, type_desc: &str) -> String {
  let replacement = match method_name {
    "trim" => "trim",
    "blank?" => "blank?",
    _ => return message,
  };
  message.push_str(&format!(
    ". String API hint: `.{method_name}` requires a String receiver, but this receiver was inferred as `{type_desc}`; fix or narrow the receiver type, or use `({replacement} receiver)` for direct argument-type diagnostics"
  ));
  message
}

pub(super) fn validate_method_call(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  // Only validate Method(Invoke) calls
  let Calcit::Method(method_name, calcit::MethodKind::Invoke(inferred_receiver_type)) = head else {
    return Ok(());
  };

  // Need receiver to validate
  let Some(receiver) = args.first() else {
    return Ok(());
  };

  // Trait declarations encode a member signature as `deftrait T .show :fn`.
  // The temporary Dynamic method receiver and the trailing tag are syntax, not
  // a value-level method call, so the trait declaration owns its validation.
  if matches!(inferred_receiver_type.as_ref(), CalcitTypeAnnotation::Dynamic) && matches!(receiver, Calcit::Tag(_)) {
    return Ok(());
  }

  // Get receiver type
  // Postfix method rewriting records the receiver type on the method itself.
  // Literals do not always carry a separately resolvable type in `ScopeTypes`,
  // so prefer that evidence and only fall back to resolving the expression.
  let type_value = resolve_type_value(receiver, scope_types).unwrap_or_else(|| inferred_receiver_type.clone());

  if REQUIRE_ASSERTION_PROOF.with(Cell::get) {
    if let Some(signature) = type_inference::method_call_signature(head, args, scope_types) {
      let mut signature = signature.as_ref().clone();
      if let Some(bindings) = method_receiver_bindings(&type_value, &signature, Some(scope_types)) {
        Arc::make_mut(&mut signature.generics).extend(bindings.keys().cloned());
      }
      // Query metadata specializes a receiver for display. Invocation proof
      // must instead bind the original method against every actual input.
      reject_strict_unproven_generic_relation(head, args, &signature, scope_types, file_ns, call_stack, head.get_location())?;
    } else {
      let contract = scoped_static_method_contract(type_value.as_ref(), method_name, scope_types);
      if let Some(mut arg_types) = contract.arg_types {
        arg_types.insert(0, type_value.clone());
        let signature = CalcitFnTypeAnnotation {
          open_reason: Default::default(),
          cases: Default::default(),
          guard: None,
          arg_types,
          runtime_arity: None,
          return_type: contract.return_type.unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone()),
          rest_type: contract.rest_type,
          generics: Arc::new(contract.generics.into_iter().map(Arc::from).collect()),
          where_bounds: Arc::new(vec![]),
          fn_kind: SchemaKind::Fn,
          features: Arc::new(HashSet::new()),
        };
        reject_strict_unproven_generic_relation(head, args, &signature, scope_types, file_ns, call_stack, head.get_location())?;
      }
    }
  }

  if let Some(traits) = trait_list_for_receiver(type_value.as_ref(), scope_types) {
    let method_str = method_name.as_ref();
    match resolve_trait_method(&traits, method_str) {
      TraitMethodResolution::Selected(_) => return Ok(()),
      TraitMethodResolution::Ambiguous(candidates) => {
        let origins = candidates
          .iter()
          .map(|candidate| candidate.trait_def.origin_label())
          .collect::<Vec<_>>()
          .join(", ");
        return Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Type,
          format!(
            "ambiguous strict method `.{method_name}` is declared by {origins}; use `&trait-call Trait :{method_name} receiver ...` to select a nominal trait origin"
          ),
          "E_AMBIGUOUS_TRAIT_METHOD",
          call_stack,
          head.get_location(),
        ));
      }
      TraitMethodResolution::Invalid(error) => {
        return Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Type,
          error,
          "E_INVALID_TRAIT_SCHEMA",
          call_stack,
          head.get_location(),
        ));
      }
      TraitMethodResolution::Missing => {}
    }

    let methods_list = collect_trait_method_names(&traits).join(" ");
    let type_desc = describe_type(type_value.as_ref());
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Type,
        append_string_method_receiver_hint(
          format!("unknown method `.{method_name}` for {type_desc}. Available methods: {methods_list}"),
          method_name,
          &type_desc,
        ),
        call_stack,
        head.get_location(),
      )
      .with_code("E_UNKNOWN_METHOD"),
    );
  }

  // `Show` is opt-in even while the core implementation tables are still
  // bootstrapping. Without this explicit branch, a primitive receiver can
  // have no resolved impl table yet and method validation would skip it.
  if method_name.as_ref() == "show"
    && static_method_descriptors(type_value.as_ref()).is_some_and(|methods| methods.iter().all(|method| method.name != ".show"))
  {
    let type_desc = describe_type(type_value.as_ref());
    return Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!(
        "unknown method `.show` for {type_desc}. Show is opt-in; attach an explicit `defimpl ... calcit.core/Show` implementation, or use `.debug` for the built-in diagnostic representation"
      ),
      call_stack,
      head.get_location(),
    ).with_code("E_SHOW_NOT_IMPLEMENTED"));
  }

  // String keeps its core `Countable` impl so `count` and trait-bound calls still
  // work, which would otherwise resolve the retired `.count` through that impl.
  if let Some(migration) = retired_trait_reachable_method_migration(type_value.as_ref(), method_name) {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "method `.{method_name}` for {} was retired: {migration}",
        describe_type(type_value.as_ref())
      ),
      "E_RETIRED_METHOD",
      call_stack,
      head.get_location(),
    ));
  }

  // Get impl structs for the type
  let Some(impl_values) = get_impls_from_type(&type_value) else {
    return Ok(()); // No impl struct, skip validation
  };

  // Check if method exists in the impls
  let method_str = method_name.as_ref();
  match resolve_impl_method(type_value.as_ref(), &impl_values, method_str) {
    ImplMethodResolution::Selected(candidate)
      if strict_types_enabled()
        && should_emit_project_source_lint(file_ns)
        && candidate.impl_value.is_inherent()
        && !is_builtin_method_candidate(type_value.as_ref(), &candidate) =>
    {
      return Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        format!(
          "strict method `.{method_name}` resolves only through originless legacy impl bag `{}`; define a nominal trait with `deftrait`/`defimpl`, or call a typed named function directly",
          candidate.impl_value.name()
        ),
        "E_ORIGINLESS_METHOD_DISPATCH",
        call_stack,
        head.get_location(),
      ));
    }
    ImplMethodResolution::Selected(candidate) => {
      reject_unproven_struct_update(candidate.entry, args, scope_types, file_ns, call_stack)?;
      return Ok(());
    }
    ImplMethodResolution::Ambiguous(candidates) => {
      return Err(ambiguous_impl_method_error(
        method_str,
        &candidates,
        call_stack,
        head.get_location(),
      ));
    }
    ImplMethodResolution::Missing => {}
  }

  // A named receiver type whose definition failed to load resolves from source
  // without its attached impls; report the load failure, not a missing method (#1712).
  if let CalcitTypeAnnotation::TypeRef(name, _) = type_value.as_ref()
    && let Some((ns, def)) = name.trim_start_matches('\'').trim_start_matches(':').rsplit_once('/')
    && let Err(error) = runner::evaluate_symbol_from_program(def, ns, None, &CallStackList::default())
  {
    return Err(
      CalcitErr::use_msg_stack_location(
        error.kind,
        format!(
          "method `.{method_name}` cannot be resolved because receiver type `{ns}/{def}` failed to load: {}",
          error.msg
        ),
        call_stack,
        head.get_location(),
      )
      .with_code("E_METHOD_RECEIVER_LOAD_FAILED"),
    );
  }

  // Method not found, generate error
  let mut methods = vec![];
  for struct_def in impl_values.iter() {
    for field in struct_def.fields().iter() {
      methods.push(field.to_string());
    }
  }
  let methods_list = methods.join(" ");
  let type_desc = describe_type(type_value.as_ref());
  if let Some(migration) = retired_method_migration(type_value.as_ref(), method_name) {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!("method `.{method_name}` for {type_desc} was retired: {migration}"),
      "E_RETIRED_METHOD",
      call_stack,
      head.get_location(),
    ));
  }
  Err(
    CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      append_string_method_receiver_hint(
        format!("unknown method `.{method_name}` for {type_desc}. Available methods: {methods_list}"),
        method_name,
        &type_desc,
      ),
      call_stack,
      head.get_location(),
    )
    .with_code("E_UNKNOWN_METHOD"),
  )
}

/// Check if a type annotation represents a callable type (function or method)
pub(super) fn is_callable_type(type_ann: &CalcitTypeAnnotation) -> bool {
  match type_ann {
    CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn => true,
    CalcitTypeAnnotation::Nullable(_, NullableOrigin::Inferred) => false,
    CalcitTypeAnnotation::Dynamic => true,
    CalcitTypeAnnotation::TypeRef(_, _) | CalcitTypeAnnotation::TypeSlot(_) => type_ann.resolve_to_nonoptional_fn().is_some(),
    _ => false,
  }
}

/// Calling a value whose static type is Dynamic passes every check and fails
/// at runtime when it is not a function; require a `fn?` test or a decoded Fn
/// type first, as `E_DYNAMIC_METHOD_DISPATCH` does for methods. JS FFI
/// definitions keep calling host functions directly.
pub(super) fn warn_on_dynamic_call_head(
  head: &Calcit,
  scope_types: &ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  if file_ns.starts_with(calcit::CORE_NS) || !should_emit_project_source_lint(file_ns) || current_function_has_js_ffi_feature() {
    return;
  }
  let (head_type, location, label) = match head {
    Calcit::Local(local) => {
      let head_type = if matches!(*local.type_info, CalcitTypeAnnotation::Dynamic) {
        scope_types.get(&local.sym).cloned()
      } else {
        Some(local.type_info.clone())
      };
      (head_type, head.get_location(), format!("variable `{}`", local.sym))
    }
    Calcit::List(items) => (
      infer_type_from_expr(head, scope_types),
      // A resolved import head drops its coordinate; an operand still carries one.
      derive_list_call_expr_location(items).or_else(|| items.iter().skip(1).find_map(derive_call_expr_location)),
      "the result of the head expression".to_owned(),
    ),
    _ => return,
  };
  if !matches!(head_type.as_deref(), Some(CalcitTypeAnnotation::Dynamic)) {
    return;
  }
  // A head without a source coordinate in this namespace was produced by a macro.
  let Some(location) = location.filter(|location| location.ns.as_ref() == file_ns && location.def.as_ref() != GENERATED_DEF) else {
    return;
  };
  let message = format!(
    "[Error] calling {label}, whose type is Dynamic, in {file_ns}; it fails at runtime unless it is a function: narrow it with `(if (fn? f) (f ...) ...)` or give it an Fn schema"
  );
  gen_check_warning_with_location_code(message, "E_DYNAMIC_CALL", location, check_warnings);
}

/// Check if an expression's inferred type is callable, and warn if not
pub(super) fn check_callable_type(
  expr: &Calcit,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  // Skip check for expressions that are obviously callable at runtime
  match expr {
    // These are always callable
    Calcit::Fn { .. }
    | Calcit::Proc(..)
    | Calcit::Registered { .. }
    | Calcit::Method(_, _)
    | Calcit::RawCode(..)
    | Calcit::Symbol { .. } => (),

    // Untyped external JS imports retain their existing explicit host boundary.
    Calcit::Import(import) if matches!(import.info.as_ref(), ImportInfo::JsDefault { .. }) => (),

    // For List expressions, check if it's a function call that returns a callable
    Calcit::List(_) => {
      if let Some(type_ann) = infer_type_from_expr(expr, scope_types)
        && !is_callable_type(&type_ann)
      {
        let type_desc = describe_type(&type_ann);
        gen_check_warning_code(
          format!("[Error] trying to call a non-function value of type {type_desc}. Expression: `{expr}`, at {file_ns}/{def_name}"),
          "E_CALL_NON_FUNCTION",
          file_ns,
          check_warnings,
        );
      }
    }

    // For Local variables, check their type info
    Calcit::Local(local) => {
      let type_ann = if matches!(*local.type_info, CalcitTypeAnnotation::Dynamic) {
        scope_types.get(&local.sym).map(|t| t.as_ref()).unwrap_or(&*local.type_info)
      } else {
        &*local.type_info
      };
      if !is_callable_type(type_ann) {
        let type_desc = describe_type(type_ann);
        gen_check_warning_code(
          format!(
            "[Error] trying to call variable `{}` of non-function type {type_desc}, at {file_ns}/{def_name}",
            local.sym
          ),
          "E_CALL_NON_FUNCTION",
          file_ns,
          check_warnings,
        );
      }
    }

    // Other types are definitely not callable
    _ => {
      if let Some(type_ann) = infer_type_from_expr(expr, scope_types)
        && !is_callable_type(&type_ann)
      {
        let type_desc = describe_type(&type_ann);
        gen_check_warning_code(
          format!("[Error] trying to call a non-function value of type {type_desc}. Expression: `{expr}`, at {file_ns}/{def_name}"),
          "E_CALL_NON_FUNCTION",
          file_ns,
          check_warnings,
        );
      }
    }
  }
}

pub(super) fn macro_syntax_contract_label(contract: &MacroSyntaxType) -> String {
  match contract {
    MacroSyntaxType::Syntax => "Syntax".to_owned(),
    MacroSyntaxType::SyntaxSymbol => "SyntaxSymbol".to_owned(),
    MacroSyntaxType::SyntaxList => "SyntaxList".to_owned(),
    MacroSyntaxType::Expr(semantic) => format!("Expr<{}>", semantic.to_brief_string()),
  }
}

pub(super) fn macro_input_contract(signature: &MacroSignature, idx: usize) -> Option<&MacroSyntaxType> {
  if idx < signature.required_inputs.len() {
    signature.required_inputs.get(idx)
  } else if idx < signature.required_inputs.len() + signature.optional_inputs.len() {
    signature.optional_inputs.get(idx - signature.required_inputs.len())
  } else {
    signature.rest_input.as_ref()
  }
}

/// Core condition macros expand into `if`, where `check_if_condition_is_bool`
/// produces uniform condition-specific errors without aborting on the first operand.
pub(super) fn core_condition_macro_defers_bool_input(def_ns: &str, macro_name: &str) -> bool {
  (def_ns == calcit::CORE_NS
    && matches!(
      macro_name,
      "and" | "or" | "when" | "when-not" | "if-not" | "assert" | "&assert-then"
    ))
    || (def_ns == "calcit.test" && macro_name == "is")
}

/// Whether `signature`'s variadic `:rest (Expr T)` slot represents a sequential
/// expression block whose final expression determines `T` (such as `do`), rather
/// than requiring every non-tail side-effect expression to share `T`.
pub(super) fn is_tail_polymorphic_rest_input(signature: &MacroSignature) -> bool {
  let Some(MacroSyntaxType::Expr(rest_expected)) = &signature.rest_input else {
    return false;
  };
  let CalcitTypeAnnotation::TypeVar(rest_var) = rest_expected.as_ref() else {
    return false;
  };
  if !signature.generics.contains(rest_var) {
    return false;
  }
  let used_in_fixed_inputs = signature
    .required_inputs
    .iter()
    .chain(signature.optional_inputs.iter())
    .any(|contract| match contract {
      MacroSyntaxType::Expr(semantic) => {
        semantic.any_component(|item| matches!(item, CalcitTypeAnnotation::TypeVar(v) if v == rest_var))
      }
      MacroSyntaxType::Syntax | MacroSyntaxType::SyntaxSymbol | MacroSyntaxType::SyntaxList => false,
    });
  if used_in_fixed_inputs {
    return false;
  }
  match &signature.expansion {
    MacroExpansionType::Expr(expansion) => {
      matches!(expansion.as_ref(), CalcitTypeAnnotation::TypeVar(v) if v == rest_var)
    }
    MacroExpansionType::Definition(_) | MacroExpansionType::Dynamic | MacroExpansionType::Declarations => false,
  }
}

fn normalize_pre_expansion_macro_expr_type(annotation: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  match annotation.as_ref() {
    CalcitTypeAnnotation::Custom(custom) => match custom.as_ref() {
      Calcit::Impl(_) => Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("impl")))),
      Calcit::Trait(_) => Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("trait")))),
      _ => annotation,
    },
    CalcitTypeAnnotation::List(inner) => Arc::new(CalcitTypeAnnotation::List(normalize_pre_expansion_macro_expr_type(inner.clone()))),
    _ => annotation,
  }
}

fn macro_display_name(def_ns: &str, macro_name: &str) -> String {
  if def_ns.is_empty() || def_ns == calcit::CORE_NS {
    macro_name.to_owned()
  } else {
    format!("{def_ns}/{macro_name}")
  }
}

/// Fail fast at the macro call site if raw argument count cannot bind `info.args`,
/// even when a synthetic or wide `MacroSignature` allowed the call through.
pub(super) fn validate_macro_args_arity(
  def_ns: &str,
  macro_name: &str,
  param_labels: &[calcit::CalcitArgLabel],
  args: &CalcitList,
  call_stack: &CallStackList,
  call_location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  let mut required = 0usize;
  let mut has_rest = false;
  for label in param_labels {
    match label {
      calcit::CalcitArgLabel::RestMark => {
        has_rest = true;
        break;
      }
      calcit::CalcitArgLabel::Idx(_) => required += 1,
    }
  }
  if args.len() < required || (!has_rest && args.len() > required) {
    let expected = if has_rest {
      format!("at least {required}")
    } else {
      required.to_string()
    };
    let display_name = macro_display_name(def_ns, macro_name);
    let mut error = CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Arity,
      format!(
        "macro input-syntax violation in `{display_name}`: expected {expected} argument(s), got {}",
        args.len()
      ),
      "E_MACRO_INPUT_ARITY",
      call_stack,
      call_location,
    );
    error.hint = Some(
      format!("Check the argument count of macro `{display_name}` against its `defmacro` parameter list and `Macro` signature.")
        .into_boxed_str(),
    );
    return Err(error);
  }
  Ok(())
}

pub(super) fn validate_macro_call_inputs(
  def_ns: &str,
  macro_name: &str,
  signature: &MacroSignature,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  call_stack: &CallStackList,
  call_location: Option<NodeLocation>,
) -> Result<HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>, CalcitErr> {
  let mut bindings = HashMap::new();
  let display_name = macro_display_name(def_ns, macro_name);
  let min = signature.required_inputs.len();
  let max = signature.required_inputs.len() + signature.optional_inputs.len();
  if args.len() < min || (signature.rest_input.is_none() && args.len() > max) {
    let expected = if signature.rest_input.is_some() {
      format!("at least {min}")
    } else if min == max {
      min.to_string()
    } else {
      format!("{min}..={max}")
    };
    let mut error = CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Arity,
      format!(
        "macro input-syntax violation in `{display_name}`: expected {expected} argument(s), got {}",
        args.len()
      ),
      "E_MACRO_INPUT_ARITY",
      call_stack,
      call_location,
    );
    error.hint = Some(format!("Check the argument count of macro `{display_name}` against its `Macro` signature.").into_boxed_str());
    return Err(error);
  }
  let tail_polymorphic_rest = is_tail_polymorphic_rest_input(signature);
  for (idx, arg) in args.iter().enumerate() {
    let Some(contract) = macro_input_contract(signature, idx) else {
      continue;
    };
    let shape_matches = match contract {
      MacroSyntaxType::Syntax | MacroSyntaxType::Expr(_) => true,
      MacroSyntaxType::SyntaxSymbol => matches!(arg, Calcit::Symbol { .. }),
      MacroSyntaxType::SyntaxList => matches!(arg, Calcit::List(_)),
    };
    if !shape_matches {
      let mut error = CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        format!(
          "macro input-syntax violation in `{display_name}` at argument {}: expected {}, got {}",
          idx + 1,
          macro_syntax_contract_label(contract),
          brief_type_of_value(arg)
        ),
        "E_MACRO_INPUT_SYNTAX",
        call_stack,
        arg.get_location().or_else(|| call_location.clone()),
      );
      error.hint = Some(
        format!(
          "Macro `{display_name}` requires {} at argument {} (declared in its `Macro` signature).",
          macro_syntax_contract_label(contract),
          idx + 1
        )
        .into_boxed_str(),
      );
      return Err(error);
    }
    if tail_polymorphic_rest && idx >= max && (idx + 1 < args.len() || args.iter().any(type_checking::may_rebind_local)) {
      continue;
    }
    if let MacroSyntaxType::Expr(expected) = contract
      && !(matches!(expected.as_ref(), CalcitTypeAnnotation::Bool) && core_condition_macro_defers_bool_input(def_ns, macro_name))
      && let Some(actual) = infer_type_from_expr(arg, scope_types).map(normalize_pre_expansion_macro_expr_type)
      && !matches!(actual.as_ref(), CalcitTypeAnnotation::Dynamic)
      && !actual.as_ref().compatible_with_bindings(expected.as_ref(), &mut bindings)
    {
      let mut error = CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        format!(
          "macro input-syntax violation in `{display_name}` at argument {}: expression expects semantic type `{}`, got `{}`",
          idx + 1,
          expected.to_brief_string(),
          actual.to_brief_string()
        ),
        "E_MACRO_INPUT_EXPR_TYPE",
        call_stack,
        arg.get_location().or_else(|| call_location.clone()),
      );
      error.hint = Some(
        format!(
          "Pass an expression of type `{}` to argument {} of macro `{display_name}`.",
          expected.to_brief_string(),
          idx + 1
        )
        .into_boxed_str(),
      );
      return Err(error);
    }
  }
  Ok(bindings)
}

pub(super) fn is_definition_syntax(code: &Calcit) -> bool {
  let Calcit::List(xs) = code else { return false };
  match xs.first() {
    Some(Calcit::Syntax(head, _)) => matches!(
      head,
      CalcitSyntax::Defn | CalcitSyntax::Defmacro | CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport
    ),
    Some(Calcit::Symbol { sym, .. }) => matches!(
      sym.as_ref(),
      "defn" | "defmacro" | "defstruct" | "defenum" | "deftrait" | "defimpl" | "defwasm-export" | "defwasm-import"
    ),
    _ => false,
  }
}

pub(super) fn validate_macro_expansion_result(
  macro_name: &str,
  signature: &MacroSignature,
  expansion: (&Calcit, &Calcit),
  scope_types: &ScopeTypes,
  mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  call_stack: &CallStackList,
  call_location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  let (raw_expansion, processed) = expansion;
  match &signature.expansion {
    MacroExpansionType::Dynamic => Ok(()),
    MacroExpansionType::Declarations => {
      let valid = is_definition_syntax(raw_expansion)
        || matches!(raw_expansion, Calcit::List(xs) if xs.first().is_some_and(|head| matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "do")) && xs.iter().skip(1).all(is_definition_syntax));
      if valid {
        Ok(())
      } else {
        Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Type,
          format!("macro expansion-result violation in `{macro_name}`: expected Declarations, got `{raw_expansion}`"),
          "E_MACRO_EXPANSION_DECLARATIONS",
          call_stack,
          raw_expansion.get_location().or(call_location),
        ))
      }
    }
    MacroExpansionType::Definition(expected) => {
      if !is_definition_syntax(raw_expansion) {
        return Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Type,
          format!(
            "macro expansion-result violation in `{macro_name}`: expected Definition<{}>",
            expected.to_brief_string()
          ),
          "E_MACRO_EXPANSION_DEFINITION",
          call_stack,
          raw_expansion.get_location().or(call_location),
        ));
      }
      if let Some(actual) = resolve_type_value(processed, scope_types)
        && !matches!(actual.as_ref(), CalcitTypeAnnotation::Dynamic)
        && !actual.as_ref().compatible_with_bindings(expected.as_ref(), &mut bindings)
      {
        return Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Type,
          format!(
            "macro expansion-result violation in `{macro_name}`: expected definition type `{}`, got `{}`",
            expected.to_brief_string(),
            actual.to_brief_string()
          ),
          "E_MACRO_EXPANSION_DEFINITION_TYPE",
          call_stack,
          raw_expansion.get_location().or(call_location),
        ));
      }
      Ok(())
    }
    MacroExpansionType::Expr(expected) => {
      let Some(actual) = resolve_type_value(processed, scope_types) else {
        return Ok(());
      };
      if matches!(actual.as_ref(), CalcitTypeAnnotation::Dynamic)
        || actual.as_ref().compatible_with_bindings(expected.as_ref(), &mut bindings)
      {
        Ok(())
      } else {
        let rendered_expected = expected.substitute_type_vars(&bindings);
        Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Type,
          format!(
            "macro expansion-result violation in `{macro_name}`: expected Expr<{}>, got `{}`",
            rendered_expected.to_brief_string(),
            actual.to_brief_string()
          ),
          "E_MACRO_EXPANSION_EXPR_TYPE",
          call_stack,
          raw_expansion.get_location().or(call_location),
        ))
      }
    }
  }
}
/// Get the impl records from a type value
/// - If type_value is already a Struct, use it directly
/// - If type_value is a Tag, map to corresponding core impl list
/// - Otherwise return None
pub(super) fn collect_impls_from_value(value: &Calcit) -> Option<Vec<Arc<CalcitImpl>>> {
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

fn nominal_impl_tables(type_value: &CalcitTypeAnnotation) -> Option<(&'static str, Vec<Arc<CalcitImpl>>)> {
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

pub(super) fn get_impls_from_type(type_value: &CalcitTypeAnnotation) -> Option<Vec<Arc<CalcitImpl>>> {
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

  if let CalcitTypeAnnotation::Custom(value) = type_value {
    match value.as_ref() {
      Calcit::Import(import) => {
        return match resolve_program_value_for_preprocess(&import.ns, &import.def, import.def_id) {
          Some(value) => collect_impls_from_value(&value),
          None => None,
        };
      }
      Calcit::Symbol { sym, info, .. } => {
        let (target_ns, target_def) = match runner::parse_ns_def(sym) {
          Some((ns_part, def_part)) => (ns_part, def_part),
          None => (info.at_ns.to_owned(), sym.to_owned()),
        };
        return match resolve_program_value_for_preprocess(&target_ns, &target_def, None) {
          Some(value) => collect_impls_from_value(&value),
          None => None,
        };
      }
      _ => {}
    }
  }

  None
}

/// Resolve core impl records from a symbol name in calcit.core
pub(super) fn resolve_core_impls(symbol: &str) -> Option<Vec<Arc<CalcitImpl>>> {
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
      | CalcitTypeAnnotation::Trait(_)
      | CalcitTypeAnnotation::TraitSet(_)
      | CalcitTypeAnnotation::Nullable(_, _)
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

pub(super) fn trait_list_from_type(type_value: &CalcitTypeAnnotation) -> Option<Vec<Arc<CalcitTrait>>> {
  match type_value {
    CalcitTypeAnnotation::Trait(trait_def) | CalcitTypeAnnotation::DynTrait(trait_def) => Some(vec![trait_def.to_owned()]),
    CalcitTypeAnnotation::TraitSet(traits) => Some(traits.as_ref().to_owned()),
    CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred) => trait_list_from_type(inner.as_ref()),
    _ => None,
  }
}

/// A where-bound supplies dispatch capabilities without replacing its value type.
pub(super) fn trait_list_for_receiver(type_value: &CalcitTypeAnnotation, scope: &ScopeTypes) -> Option<Vec<Arc<CalcitTrait>>> {
  trait_list_from_type(scope.generic_capability(type_value).map_or(type_value, AsRef::as_ref))
}

pub(super) fn is_trait_annotation(type_value: &CalcitTypeAnnotation) -> bool {
  matches!(type_value, CalcitTypeAnnotation::Trait(_) | CalcitTypeAnnotation::TraitSet(_))
    || matches!(type_value, CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred) if is_trait_annotation(inner.as_ref()))
}

pub(super) fn is_dynamic_annotation(type_value: &CalcitTypeAnnotation) -> bool {
  matches!(type_value, CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::DynFn)
    || matches!(type_value, CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred) if is_dynamic_annotation(inner.as_ref()))
}

pub(super) fn is_nil_joined_dynamic_payload(type_value: &CalcitTypeAnnotation) -> bool {
  matches!(type_value, CalcitTypeAnnotation::Dynamic)
    || matches!(type_value, CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred) if is_nil_joined_dynamic_payload(inner.as_ref()))
}

#[derive(Debug, PartialEq)]
pub(super) enum DynamicDispatchReceiverCause {
  MissingSchema,
  DynamicSchema,
  DynamicCallable,
  NilJoinedDynamic,
  UnboundGeneric(Arc<str>),
  UnboundTypeSlot(Arc<str>),
  ExplicitJsFfiBoundary,
}

impl DynamicDispatchReceiverCause {
  pub(super) fn label(&self) -> String {
    match self {
      Self::MissingSchema => "a missing static receiver schema".to_owned(),
      Self::DynamicSchema => "a receiver schema that resolves to Dynamic".to_owned(),
      Self::DynamicCallable => "a receiver schema that resolves to a dynamic callable".to_owned(),
      Self::NilJoinedDynamic => "an inferred nil join whose payload is Dynamic".to_owned(),
      Self::UnboundGeneric(name) => format!(
        "unbound generic `'{}` without a trait constraint",
        crate::calcit::type_annotation::source_type_variable(name)
      ),
      Self::UnboundTypeSlot(name) => format!("unbound type slot `*{name}`"),
      Self::ExplicitJsFfiBoundary => "an explicit `:js-ffi` Dynamic boundary".to_owned(),
    }
  }

  pub(super) fn migration(&self) -> &'static str {
    match self {
      Self::MissingSchema => "add a structured receiver schema or infer a concrete nominal type before method syntax",
      Self::DynamicSchema | Self::DynamicCallable | Self::NilJoinedDynamic => {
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

pub(super) fn classify_dynamic_dispatch_receiver(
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
    CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred) if is_nil_joined_dynamic_payload(inner) => {
      Some(DynamicDispatchReceiverCause::NilJoinedDynamic)
    }
    CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred) => {
      classify_dynamic_dispatch_receiver(Some(inner), inside_js_ffi_boundary)
    }
    CalcitTypeAnnotation::TypeVar(name) => Some(DynamicDispatchReceiverCause::UnboundGeneric(name.clone())),
    CalcitTypeAnnotation::TypeSlot(name) => match calcit::resolve_type_slot(name) {
      Some(resolved) => classify_dynamic_dispatch_receiver(Some(resolved.as_ref()), inside_js_ffi_boundary),
      None => Some(DynamicDispatchReceiverCause::UnboundTypeSlot(name.clone())),
    },
    _ => None,
  }
}

pub(super) fn dynamic_nominal_method_requirement(method_name: &str) -> Option<(&'static str, &'static str)> {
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
pub(super) fn annotation_dynamic_weight(type_value: &CalcitTypeAnnotation) -> usize {
  match type_value {
    CalcitTypeAnnotation::Dynamic => 200,
    CalcitTypeAnnotation::DynFn => 100,
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred)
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
pub(super) struct TraitMethodCandidate {
  pub(super) trait_def: Arc<CalcitTrait>,
  pub(super) method_type: Arc<CalcitTypeAnnotation>,
}

#[derive(Debug)]
pub(super) enum TraitMethodResolution {
  Missing,
  Selected(TraitMethodCandidate),
  Ambiguous(Vec<TraitMethodCandidate>),
  Invalid(String),
}

/// Share the validated, origin-deduplicated trait closure between dispatch
/// selection and method discovery, preserving compatibility precedence.
pub(super) fn reachable_dispatch_traits(traits: &[Arc<CalcitTrait>]) -> Result<Vec<Arc<CalcitTrait>>, String> {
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
pub(super) fn resolve_trait_method(traits: &[Arc<CalcitTrait>], method_name: &str) -> TraitMethodResolution {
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

pub(super) fn selected_trait_method(traits: &[Arc<CalcitTrait>], method_name: &str) -> Option<TraitMethodCandidate> {
  match resolve_trait_method(traits, method_name) {
    TraitMethodResolution::Selected(candidate) => Some(candidate),
    TraitMethodResolution::Ambiguous(_) | TraitMethodResolution::Missing | TraitMethodResolution::Invalid(_) => None,
  }
}

#[derive(Debug)]
pub(super) struct ImplMethodCandidate<'a> {
  pub(super) impl_value: &'a Arc<CalcitImpl>,
  pub(super) entry: &'a Calcit,
}

#[derive(Debug)]
pub(super) enum ImplMethodResolution<'a> {
  Missing,
  Selected(ImplMethodCandidate<'a>),
  Ambiguous(Vec<ImplMethodCandidate<'a>>),
}

pub(super) fn resolve_impl_method<'a>(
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
  match candidates.len() {
    0 => ImplMethodResolution::Missing,
    1 => ImplMethodResolution::Selected(candidates.into_iter().next().expect("checked one candidate")),
    _ => ImplMethodResolution::Ambiguous(candidates),
  }
}

pub(super) fn is_builtin_method_candidate(type_ref: &CalcitTypeAnnotation, candidate: &ImplMethodCandidate<'_>) -> bool {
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
  let expected_name = match core_impl_list_symbol_from_type_annotation(type_ref) {
    Some("&core-list-impls") => "&core-list-methods",
    Some("&core-string-impls") => "&core-string-methods",
    Some("&core-map-impls") => "&core-map-methods",
    Some("&core-set-impls") => "&core-set-methods",
    Some("&core-ref-impls") => "&core-ref-methods",
    Some("&core-buffer-impls") => "&core-buffer-methods",
    Some("&core-buf-list-impls") => "&core-buf-list-methods",
    Some("&core-number-impls") => "&core-number-methods",
    Some("&core-fn-impls") => "&core-fn-methods",
    Some("&core-text-scalar-impls") => "&core-text-scalar-methods",
    Some("&core-scalar-impls") => "&core-scalar-methods",
    Some("&core-cirru-quote-impls") => "&core-cirru-quote-methods",
    Some("&core-any-box-impls") => "&core-any-box-methods",
    Some("&core-def-impls") => "&core-def-methods",
    _ => return false,
  };
  candidate.impl_value.is_inherent() && candidate.impl_value.name().ref_str() == expected_name
}

pub(super) fn ambiguous_impl_method_error(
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

pub(super) fn impl_candidate_origin(candidate: &ImplMethodCandidate<'_>) -> String {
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

pub(super) fn collect_trait_method_names(traits: &[Arc<CalcitTrait>]) -> Vec<String> {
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
pub(super) fn core_impl_list_symbol_from_type_annotation(type_value: &CalcitTypeAnnotation) -> Option<&'static str> {
  type_value.core_impl_list_symbol()
}

/// Read-only method metadata resolved with the same precedence rules as static
/// method validation and inlining.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticMethodDescriptor {
  pub name: String,
  pub origin: String,
}

/// Compiler-resolved schema for one receiver method. Open signatures retain
/// declared types for discovery, but only `proven` is complete call evidence.
/// Missing, ambiguous, or unsuccessfully bound schemas have no signature.
#[derive(Debug, Clone)]
pub struct StaticMethodContract {
  pub status: &'static str,
  pub arg_types: Option<Vec<Arc<CalcitTypeAnnotation>>>,
  pub rest_type: Option<Arc<CalcitTypeAnnotation>>,
  pub return_type: Option<Arc<CalcitTypeAnnotation>>,
  pub generics: Vec<String>,
  pub bounds: Vec<String>,
  pub features: Vec<String>,
  pub definition: Option<String>,
  pub detail: Option<String>,
}

impl StaticMethodContract {
  pub(super) fn open(detail: impl Into<String>) -> Self {
    Self {
      status: "open",
      arg_types: None,
      rest_type: None,
      return_type: None,
      generics: vec![],
      bounds: vec![],
      features: vec![],
      definition: None,
      detail: Some(detail.into()),
    }
  }

  pub(super) fn open_with_definition(detail: impl Into<String>, definition: Option<String>) -> Self {
    let mut contract = Self::open(detail);
    contract.definition = definition;
    contract
  }

  pub(super) fn ambiguous(detail: impl Into<String>) -> Self {
    let mut contract = Self::open(detail);
    contract.status = "ambiguous";
    contract
  }
}

pub(super) fn checked_core_method_contract(
  receiver: &CalcitTypeAnnotation,
  namespace: &str,
  definition: &str,
) -> Option<StaticMethodContract> {
  let arity = checked_call_contract_arity(namespace, definition)?;
  let receiver_value = Calcit::Local(CalcitLocal {
    idx: 0,
    sym: Arc::from("receiver"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("calcit.query"),
      at_def: Arc::from("method-contract"),
    }),
    location: None,
    type_info: Arc::new(receiver.clone()),
  });
  let mut args = vec![receiver_value];
  args.extend(std::iter::repeat_n(Calcit::Nil, arity.saturating_sub(1)));
  let args = CalcitList::from(args.as_slice());
  let contract = resolve_checked_call_contract(namespace, definition, &args, &ScopeTypes::new())?;
  let expected_types = contract.expected_types?;
  let has_open_types = expected_types
    .iter()
    .any(|annotation| annotation_dynamic_weight(annotation.as_ref()) > 0)
    || annotation_dynamic_weight(contract.return_type.as_ref()) > 0;
  let mut types = expected_types.clone();
  types.push(contract.return_type.clone());
  let generics = crate::calcit::type_annotation::free_type_variable_names(&types)
    .iter()
    .map(|name| crate::calcit::type_annotation::source_type_variable(name))
    .map(ToString::to_string)
    .collect();
  Some(StaticMethodContract {
    status: if has_open_types { "open" } else { "proven" },
    arg_types: Some(expected_types.into_iter().skip(1).collect()),
    rest_type: None,
    return_type: Some(contract.return_type),
    generics,
    bounds: vec![],
    features: vec![],
    definition: Some(format!("{namespace}/{definition}")),
    detail: has_open_types.then(|| "specialized contract retains Dynamic or DynFn; inspect the call boundary".to_owned()),
  })
}

/// A concrete implementation can refine an open capability declaration, but
/// only after preserving its receiver obligations and feature requirements.
/// Precise trait contracts and primitive specialization keep their precedence.
pub(super) fn refined_impl_method_schema(
  receiver: &CalcitTypeAnnotation,
  trait_schema: Option<Arc<CalcitTypeAnnotation>>,
  entry_schema: Option<Arc<CalcitTypeAnnotation>>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let (Some(declared), Some(entry)) = (&trait_schema, &entry_schema) else {
    return trait_schema.or(entry_schema);
  };
  let Some(implementation) = entry.as_function() else {
    return trait_schema;
  };
  let declared_weight = annotation_dynamic_weight(declared);
  let entry_weight = annotation_dynamic_weight(entry);
  // A trait method written with a bare `Self` receiver variable cannot expose
  // container element relations (such as `Option<T>` -> `Fn T (-> U)`). Allow
  // an equally closed implementation whose receiver specializes that type var,
  // without mistaking unqualified legacy nominal names parsed as TypeVars.
  let specializes_receiver = declared.as_function().is_some_and(|capability| {
    capability.arg_types.first().is_some_and(|expected_receiver| {
      matches!(
        expected_receiver.as_ref(),
        CalcitTypeAnnotation::TypeVar(name)
          if crate::calcit::type_annotation::source_type_variable(name) == "Self"
            && capability.generics.iter().any(|generic| generic == name)
      )
    })
  }) && implementation
    .arg_types
    .first()
    .is_some_and(|actual_receiver| !matches!(actual_receiver.as_ref(), CalcitTypeAnnotation::TypeVar(_)));
  let entry_introduces_unspecialized_return_var = declared
    .as_function()
    .is_some_and(|capability| !capability.return_type.contains_type_var())
    && implementation.return_type.contains_type_var();
  let refines = !entry_introduces_unspecialized_return_var
    && (entry_weight < declared_weight || (entry_weight == declared_weight && specializes_receiver));
  if !refines || !entry.is_compatible_with(declared) {
    return trait_schema;
  }
  let mut signature = implementation.clone();
  if let Some(capability) = declared.as_function() {
    let Some(expected_receiver) = capability.arg_types.first().or(capability.rest_type.as_ref()) else {
      return trait_schema;
    };
    let mut bindings = HashMap::new();
    if !receiver.prove_with_bindings(expected_receiver, &mut bindings).is_proven()
      || capability.where_bounds.iter().any(|bound| {
        !bindings
          .get(&bound.name)
          .is_some_and(|actual| actual.is_proven_for(&bound.as_type_annotation()))
      })
    {
      // The scopes of trait and implementation variables are independent.
      // Never drop an unresolved trait obligation or bind it by spelling.
      return trait_schema;
    }
    let mut features = signature.features.as_ref().clone();
    features.extend(capability.features.iter().cloned());
    signature.features = Arc::new(features);
  }
  Some(Arc::new(CalcitTypeAnnotation::Fn(Arc::new(signature))))
}

/// Reuse dispatch selection, source schema, and receiver binding from normal
/// preprocessing instead of maintaining a query-only method registry.
pub fn static_method_contract(receiver: &CalcitTypeAnnotation, method_name: &str) -> StaticMethodContract {
  let traits = trait_list_from_type(receiver);
  let impls = if traits.is_none() { get_impls_from_type(receiver) } else { None };
  let contract = static_method_contract_with_impls(receiver, method_name, traits.as_deref(), impls.as_deref(), None);
  let contract = with_strict_dispatch_status(receiver, method_name, impls.as_deref(), contract);
  with_tuple_receiver_status(receiver, method_name, impls.as_deref(), contract)
}

/// A Tuple receiver dispatches through the List implementation, but it only
/// satisfies the trait bounds that keep its arity (`satisfies_trait_bound`).
/// When the selected method's trait is not one of them, a trait-typed view
/// would claim `Self = Tuple ...`, which neither a `:where` bound nor the
/// direct call agrees with. Report the List view a homogeneous tuple is
/// checked with, and leave a heterogeneous tuple open.
pub(super) fn with_tuple_receiver_status(
  receiver: &CalcitTypeAnnotation,
  method_name: &str,
  impls: Option<&[Arc<CalcitImpl>]>,
  contract: StaticMethodContract,
) -> StaticMethodContract {
  let CalcitTypeAnnotation::Tuple(slots) = receiver else {
    return contract;
  };
  let Some(impls) = impls else {
    return contract;
  };
  let bare_name = method_name.trim_start_matches('.');
  let ImplMethodResolution::Selected(candidate) = resolve_impl_method(receiver, impls, bare_name) else {
    return contract;
  };
  let Some(trait_def) = candidate.impl_value.origin() else {
    return contract;
  };
  if receiver.is_proven_for(&CalcitTypeAnnotation::Trait(trait_def.clone())) {
    return contract;
  }
  let trait_name = trait_def.name.ref_str();
  let Some(item) = CalcitTypeAnnotation::homogeneous_tuple_item(slots) else {
    return StaticMethodContract::open_with_definition(
      format!(
        "a heterogeneous Tuple does not satisfy `{trait_name}`; `.{bare_name}` only applies to the List view of a tuple whose slots share one type"
      ),
      contract.definition,
    );
  };
  let list_view = CalcitTypeAnnotation::List(item.clone());
  let list_impls = get_impls_from_type(&list_view);
  let mut list_contract = static_method_contract_with_impls(&list_view, method_name, None, list_impls.as_deref(), None);
  let note = format!(
    "Tuple does not satisfy `{trait_name}`, so a `:where` bound on it fails; `.{bare_name}` resolves through the List implementation and its types are those of {}",
    list_view.describe()
  );
  list_contract.detail = Some(match list_contract.detail.take() {
    Some(previous) => format!("{note}; {previous}"),
    None => note,
  });
  list_contract
}

/// Only suggest a same-named core function whose first parameter can take the
/// receiver; otherwise the suggestion would fail for the same value.
pub fn core_function_accepts_receiver(name: &str, receiver: &CalcitTypeAnnotation) -> bool {
  let schema = program::lookup_def_schema(calcit::CORE_NS, name);
  let Some(signature) = schema.as_function() else {
    return false;
  };
  let Some(first) = signature.arg_types.first().or(signature.rest_type.as_ref()) else {
    return false;
  };
  matches!(first.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_)) || receiver.is_proven_for(first)
}

/// Discovery reports whether project code can call the method under strict
/// checking, not only whether its schema resolves. Dispatch through an
/// originless legacy bag is rejected with E_ORIGINLESS_METHOD_DISPATCH, so such
/// a method is never listed as proven. Checking itself keeps using the
/// resolved schema from `scoped_static_method_contract`.
pub(super) fn with_strict_dispatch_status(
  receiver: &CalcitTypeAnnotation,
  method_name: &str,
  impls: Option<&[Arc<CalcitImpl>]>,
  mut contract: StaticMethodContract,
) -> StaticMethodContract {
  let Some(impls) = impls else {
    return contract;
  };
  let bare_name = method_name.trim_start_matches('.');
  let ImplMethodResolution::Selected(candidate) = resolve_impl_method(receiver, impls, bare_name) else {
    return contract;
  };
  if !candidate.impl_value.is_inherent() || is_builtin_method_candidate(receiver, &candidate) {
    return contract;
  }
  let alternative = if !bare_name.starts_with('&')
    && program::has_def_code(calcit::CORE_NS, bare_name)
    && core_function_accepts_receiver(bare_name, receiver)
  {
    format!("call `{}/{bare_name}` directly", calcit::CORE_NS)
  } else {
    "call a typed named function directly".to_owned()
  };
  contract.status = "open";
  contract.detail = Some(format!(
    "strict checking rejects `.{bare_name}` with E_ORIGINLESS_METHOD_DISPATCH because it resolves only through originless legacy impl bag `{}`; {alternative}",
    candidate.impl_value.name()
  ));
  contract
}

pub(super) fn scoped_static_method_contract(
  receiver: &CalcitTypeAnnotation,
  method_name: &str,
  scope: &ScopeTypes,
) -> StaticMethodContract {
  let traits = trait_list_for_receiver(receiver, scope);
  let impls = if traits.is_none() { get_impls_from_type(receiver) } else { None };
  static_method_contract_with_impls(receiver, method_name, traits.as_deref(), impls.as_deref(), Some(scope))
}

/// Resolve a complete method list while loading the receiver's implementation
/// metadata only once. Query type and bounded context views share this path.
pub fn static_method_contracts(receiver: &CalcitTypeAnnotation) -> Option<Vec<(StaticMethodDescriptor, StaticMethodContract)>> {
  let descriptors = static_method_descriptors(receiver)?;
  let traits = trait_list_from_type(receiver);
  let impls = if traits.is_none() { get_impls_from_type(receiver) } else { None };
  Some(
    descriptors
      .into_iter()
      .map(|descriptor| {
        let contract = static_method_contract_with_impls(receiver, &descriptor.name, traits.as_deref(), impls.as_deref(), None);
        let contract = with_strict_dispatch_status(receiver, &descriptor.name, impls.as_deref(), contract);
        let contract = with_tuple_receiver_status(receiver, &descriptor.name, impls.as_deref(), contract);
        (descriptor, contract)
      })
      .collect(),
  )
}

pub(super) fn static_method_contract_with_impls(
  receiver: &CalcitTypeAnnotation,
  method_name: &str,
  traits: Option<&[Arc<CalcitTrait>]>,
  impls: Option<&[Arc<CalcitImpl>]>,
  scope: Option<&ScopeTypes>,
) -> StaticMethodContract {
  let bare_name = method_name.trim_start_matches('.');
  let (schema, definition) = if let Some(traits) = traits {
    match resolve_trait_method(traits, bare_name) {
      TraitMethodResolution::Selected(candidate) => (candidate.method_type, Some(candidate.trait_def.origin_label())),
      TraitMethodResolution::Ambiguous(candidates) => {
        return StaticMethodContract::ambiguous(format!(
          "multiple trait origins: {}",
          candidates
            .iter()
            .map(|candidate| candidate.trait_def.origin_label())
            .collect::<Vec<_>>()
            .join(", ")
        ));
      }
      TraitMethodResolution::Invalid(error) => return StaticMethodContract::open(error),
      TraitMethodResolution::Missing => return StaticMethodContract::open("method is not present in the resolved trait set"),
    }
  } else {
    let Some(impls) = impls else {
      return StaticMethodContract::open("receiver has no statically resolved implementation metadata");
    };
    let selected = match resolve_impl_method(receiver, impls, bare_name) {
      ImplMethodResolution::Selected(candidate) => candidate,
      ImplMethodResolution::Ambiguous(candidates) => {
        return StaticMethodContract::ambiguous(format!(
          "multiple implementation origins: {}",
          candidates.iter().map(impl_candidate_origin).collect::<Vec<_>>().join(", ")
        ));
      }
      ImplMethodResolution::Missing => return StaticMethodContract::open("method is not present in the resolved implementation"),
    };
    let entry = selected.entry;
    match entry {
      Calcit::Import(import) => {
        if let Some(contract) = checked_core_method_contract(receiver, &import.ns, &import.def) {
          return contract;
        }
      }
      Calcit::Fn { info, .. } => {
        if let Some(contract) = checked_core_method_contract(receiver, &info.def_ns, &info.name) {
          return contract;
        }
      }
      _ => {}
    }
    let trait_schema = selected.impl_value.origin().and_then(|trait_def| {
      trait_def
        .method_index(bare_name)
        .and_then(|index| trait_def.method_types.get(index).cloned())
        .map(|schema| {
          if selected.impl_value.associated_types.is_empty() {
            return schema;
          }
          let with_assoc = crate::builtins::structs::substitute_self_assoc_types(&schema, &selected.impl_value.associated_types);
          let bind_generics = |generics: &[Arc<str>], args: &[Arc<CalcitTypeAnnotation>]| {
            let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
            for (g, arg) in generics.iter().zip(args.iter()) {
              bindings.insert(g.clone(), arg.clone());
              let stripped = g.trim_start_matches('\'');
              if stripped != g.as_ref() {
                bindings.insert(Arc::from(stripped), arg.clone());
              } else {
                bindings.insert(Arc::from(format!("'{stripped}")), arg.clone());
              }
            }
            with_assoc.substitute_type_vars(&bindings)
          };
          // If the receiver is a parameterized generic struct/enum (e.g. `Box<Number>`),
          // instantiate the impl's generic parameters inside the substituted associated types.
          match receiver {
            CalcitTypeAnnotation::Struct(struct_def, args)
              if !struct_def.generics.is_empty() && struct_def.generics.len() == args.len() =>
            {
              bind_generics(&struct_def.generics, args)
            }
            CalcitTypeAnnotation::Enum(enum_def, args)
              if !enum_def.generics().is_empty() && enum_def.generics().len() == args.len() =>
            {
              bind_generics(enum_def.generics(), args)
            }
            CalcitTypeAnnotation::TypeRef(_, args) if !args.is_empty() => {
              if let Some(struct_def) = receiver.resolve_to_struct()
                && struct_def.generics.len() == args.len()
              {
                return bind_generics(&struct_def.generics, args);
              }
              if let Some(enum_def) = receiver.resolve_to_enum()
                && enum_def.generics().len() == args.len()
              {
                return bind_generics(enum_def.generics(), args);
              }
              with_assoc
            }
            CalcitTypeAnnotation::List(elem) => bind_generics(&[Arc::from("T")], std::slice::from_ref(elem)),
            CalcitTypeAnnotation::Set(elem) => bind_generics(&[Arc::from("T")], std::slice::from_ref(elem)),
            CalcitTypeAnnotation::Map(k, v) => {
              // Empty maps (`Map<Never, Never>`) accept any lookup key while still returning Option<Never>.
              let effective_k = if bare_name == "get" && matches!(k.as_ref(), CalcitTypeAnnotation::Never) {
                calcit::DYNAMIC_TYPE.clone()
              } else {
                k.clone()
              };
              bind_generics(&[Arc::from("K"), Arc::from("V")], &[effective_k, v.clone()])
            }
            CalcitTypeAnnotation::Tuple(slots) => {
              if let Some(elem) = CalcitTypeAnnotation::homogeneous_tuple_item(slots) {
                bind_generics(&[Arc::from("T")], std::slice::from_ref(elem))
              } else {
                with_assoc
              }
            }
            _ => with_assoc,
          }
        })
    });
    let (entry_schema, definition) = match entry {
      Calcit::Import(import) => (
        Some(program::lookup_def_schema(&import.ns, &import.def)),
        Some(format!("{}/{}", import.ns, import.def)),
      ),
      Calcit::Fn { info, .. } => (
        Some(Arc::new(CalcitTypeAnnotation::from_calcit_fn(info))),
        info
          .def_ref
          .as_ref()
          .map(|reference| format!("{}/{}", reference.def_ns, reference.def_name)),
      ),
      Calcit::Proc(proc) => {
        let (namespace, definition) = proc.get_ns_def();
        let source_schema = program::lookup_def_schema(namespace, definition);
        (
          if matches!(source_schema.as_ref(), CalcitTypeAnnotation::Fn(_)) {
            Some(source_schema)
          } else {
            proc.get_type_signature().map(|signature| {
              Arc::new(CalcitTypeAnnotation::from_proc_parts(
                signature.arg_types.clone(),
                signature.return_type.clone(),
                proc.arity(),
              ))
            })
          },
          Some(format!("{namespace}/{definition}")),
        )
      }
      _ => (
        scope
          .and_then(|scope_types| type_inference::infer_type_from_expr(entry, scope_types))
          .or_else(|| type_inference::infer_static_type_from_expr(entry)),
        None,
      ),
    };
    let Some(schema) = refined_impl_method_schema(receiver, trait_schema, entry_schema) else {
      return StaticMethodContract::open("selected method has no callable schema");
    };
    (schema, definition)
  };

  let Some(signature) = schema.as_function() else {
    return StaticMethodContract::open_with_definition("selected method schema is not callable", definition);
  };
  let Some(expected_receiver) = signature.arg_types.first().or(signature.rest_type.as_ref()) else {
    return StaticMethodContract::open_with_definition("selected method schema has no receiver parameter", definition);
  };
  let Some(bindings) = method_receiver_bindings(receiver, signature, scope) else {
    return StaticMethodContract::open_with_definition(
      format!(
        "receiver {} cannot prove schema receiver {}",
        receiver.describe(),
        expected_receiver.describe()
      ),
      definition,
    );
  };
  for bound in signature.where_bounds.iter() {
    if let Some(actual) = bindings.get(&bound.name)
      && !actual.is_proven_for(&bound.as_type_annotation())
    {
      return StaticMethodContract::open_with_definition(
        format!("receiver cannot prove bound {}", bound.to_brief_string()),
        definition,
      );
    }
  }
  let mut features = signature.features.iter().map(|feature| feature.to_string()).collect::<Vec<_>>();
  features.sort();
  let arg_types = signature
    .arg_types
    .iter()
    .skip(1)
    .map(|arg| arg.substitute_type_vars(&bindings))
    .collect::<Vec<_>>();
  let rest_type = signature.rest_type.as_ref().map(|rest| rest.substitute_type_vars(&bindings));
  let return_type = signature.return_type.substitute_type_vars(&bindings);
  let has_open_types = annotation_dynamic_weight(expected_receiver.as_ref()) > 0
    || arg_types
      .iter()
      .any(|annotation| annotation_dynamic_weight(annotation.as_ref()) > 0)
    || rest_type
      .as_ref()
      .is_some_and(|annotation| annotation_dynamic_weight(annotation.as_ref()) > 0)
    || annotation_dynamic_weight(return_type.as_ref()) > 0;
  StaticMethodContract {
    status: if has_open_types { "open" } else { "proven" },
    arg_types: Some(arg_types),
    rest_type,
    return_type: Some(return_type),
    generics: signature
      .generics
      .iter()
      .filter(|name| !bindings.contains_key(*name))
      .map(|name| crate::calcit::type_annotation::source_type_variable(name))
      .map(ToString::to_string)
      .collect(),
    bounds: signature
      .where_bounds
      .iter()
      .filter(|bound| !bindings.contains_key(&bound.name))
      .map(|bound| bound.to_brief_string())
      .collect(),
    features,
    definition,
    detail: has_open_types.then(|| "specialized schema retains Dynamic or DynFn; precise call contract is unproven".to_owned()),
  }
}

/// List methods available for a statically known type, ordered from higher to
/// lower dispatch precedence. Returns `None` when method metadata cannot be
/// resolved (for example for a dynamic or untyped external JS value).
pub fn static_method_descriptors(type_value: &CalcitTypeAnnotation) -> Option<Vec<StaticMethodDescriptor>> {
  if let Some(traits) = trait_list_from_type(type_value) {
    let mut seen = HashSet::new();
    let mut methods = vec![];
    for trait_def in reachable_dispatch_traits(&traits).ok()? {
      for (method, kind) in trait_def.methods.iter().zip(trait_def.member_kinds.iter()) {
        if *kind != CalcitTraitMemberKind::Method {
          continue;
        }
        let name = format!(".{}", method.ref_str());
        if seen.insert(name.clone()) {
          methods.push(StaticMethodDescriptor {
            name,
            origin: trait_def.origin_label(),
          });
        }
      }
    }
    return Some(methods);
  }

  if let Some(impls) = get_impls_from_type(type_value) {
    let last_wins = core_impl_list_symbol_from_type_annotation(type_value).is_none();
    let ordered_impls: Box<dyn Iterator<Item = &Arc<CalcitImpl>>> = if last_wins {
      Box::new(impls.iter().rev())
    } else {
      Box::new(impls.iter())
    };
    let mut seen = HashSet::new();
    let mut methods = vec![];

    for imp in ordered_impls {
      let origin = imp
        .origin()
        .map(|trait_def| trait_def.origin_label())
        .unwrap_or_else(|| format!("<originless>/{}", imp.name()));
      for field in imp.fields().iter() {
        // A retired method that a core trait impl still carries is not offered as a method.
        if retired_trait_reachable_method_migration(type_value, field.ref_str()).is_some() {
          continue;
        }
        let name = format!(".{}", field.ref_str());
        if seen.insert(name.clone()) {
          methods.push(StaticMethodDescriptor {
            name,
            origin: origin.clone(),
          });
        }
      }
    }
    return Some(methods);
  }

  match type_value {
    CalcitTypeAnnotation::Dynamic
    | CalcitTypeAnnotation::JsObject
    | CalcitTypeAnnotation::Custom(_)
    | CalcitTypeAnnotation::TypeRef(_, _)
    | CalcitTypeAnnotation::TypeSlot(_) => None,
    CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred) => static_method_descriptors(inner.as_ref()),
    _ => Some(vec![]),
  }
}

pub(super) enum PredicateDispatch {
  Implementations(Vec<Arc<CalcitImpl>>),
  Interface(Arc<CalcitTrait>),
}

/// Public collection branches precede method dispatch. A nominal receiver's
/// attached methods take precedence over the core fallback, as in invoke_method.
pub(super) fn public_predicate_dispatch(
  value: &Calcit,
  receiver: &CalcitTypeAnnotation,
  name: &str,
  file_ns: &str,
  scope: &ScopeTypes,
) -> Option<PredicateDispatch> {
  use CalcitTypeAnnotation as T;
  if receiver.open_family_name() == Some("AnyStruct")
    || matches!(receiver, T::List(_) | T::Tuple(_) | T::Map(..) | T::Set(_))
    || (name != "filter" && matches!(receiver, T::String))
  {
    return None;
  }
  if let T::Nullable(inner, _) = receiver {
    return is_provably_missing_collection_method(value, inner, name, file_ns, scope)
      .then(|| PredicateDispatch::Implementations(Vec::new()));
  }
  if let Some(union_def) = receiver.resolve_to_union() {
    let Ok(members) = union_def.checked_members() else {
      return None;
    };
    return (!members.is_empty()
      && members
        .iter()
        .all(|member| is_provably_missing_collection_method(value, &member.annotation, name, file_ns, scope)))
    .then(|| PredicateDispatch::Implementations(Vec::new()));
  }
  if let T::DynTrait(trait_def) = receiver {
    return super::object_safety::resolve_dyn_trait_definition(trait_def, file_ns, Some(scope))
      .ok()
      .flatten()
      .map(PredicateDispatch::Interface);
  }
  let impls = if let Some((core, attached)) = nominal_impl_tables(receiver) {
    if !type_inference::expr_has_complete_impls(value, receiver, scope) {
      return None;
    }
    if attached.iter().any(|imp| imp.get(name).is_some()) {
      attached
    } else {
      // Core tables use their first matching entry; only attached user
      // methods reject multiple origins at runtime.
      resolve_core_impls(core)?
        .into_iter()
        .find(|imp| imp.get(name).is_some())
        .into_iter()
        .collect()
    }
  } else if matches!(receiver, T::FfiResource) {
    Vec::new()
  } else {
    get_impls_from_type(receiver)?
  };
  Some(PredicateDispatch::Implementations(impls))
}

/// Returns true only when `receiver` is provably closed and has no implementation
/// of `.name` (nor belongs to the built-in collection branches for `name`).
fn is_provably_missing_collection_method(
  value: &Calcit,
  receiver: &CalcitTypeAnnotation,
  name: &str,
  file_ns: &str,
  scope: &ScopeTypes,
) -> bool {
  let expanded = CalcitTypeAnnotation::expand_value_type_aliases(&Arc::new(receiver.clone()));
  match public_predicate_dispatch(value, expanded.as_ref(), name, file_ns, scope) {
    Some(PredicateDispatch::Implementations(impls)) => {
      matches!(resolve_impl_method(expanded.as_ref(), &impls, name), ImplMethodResolution::Missing)
    }
    Some(PredicateDispatch::Interface(trait_def)) => {
      matches!(
        resolve_trait_method(std::slice::from_ref(&trait_def), name),
        TraitMethodResolution::Missing
      )
    }
    None => false,
  }
}

pub(super) enum PredicateTarget<'a> {
  Implementation(ImplMethodCandidate<'a>),
  Interface,
}

pub(super) fn checked_predicate_method<'a>(
  receiver: &CalcitTypeAnnotation,
  dispatch: &'a PredicateDispatch,
  name: &str,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  call_stack: &CallStackList,
  location: Option<NodeLocation>,
) -> Result<Option<PredicateTarget<'a>>, CalcitErr> {
  let strict = strict_types_enabled();
  // `empty?`, `contains?`, and `includes?` enforce a Bool result; `filter`
  // returns the filtered collection produced by `.filter`.
  let requires_bool_return = name != "filter";
  let missing = || {
    CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "`{name}` needs a receiver with method `.{name}`; {} has no such method",
        receiver.describe()
      ),
      "E_UNKNOWN_METHOD",
      call_stack,
      location.clone(),
    )
  };
  let (selected, signature, result) = match dispatch {
    PredicateDispatch::Implementations(impls) => {
      let selected = match resolve_impl_method(receiver, impls, name) {
        ImplMethodResolution::Selected(selected) => selected,
        ImplMethodResolution::Ambiguous(candidates) => {
          return Err(ambiguous_impl_method_error(name, &candidates, call_stack, location));
        }
        ImplMethodResolution::Missing if strict => return Err(missing()),
        _ => return Ok(None),
      };
      if !strict {
        return Ok(Some(PredicateTarget::Implementation(selected)));
      }
      let signature = type_inference::infer_type_from_expr(selected.entry, scope_types).and_then(|ty| ty.resolve_to_nonoptional_fn());
      let result = static_method_contract_with_impls(receiver, name, None, Some(impls), Some(scope_types)).return_type;
      (Some(PredicateTarget::Implementation(selected)), signature, result)
    }
    PredicateDispatch::Interface(trait_def) if strict => {
      // The vtable supplies the concrete receiver. Only its exposed arguments
      // and result belong to the public predicate call.
      let signature = match resolve_trait_method(std::slice::from_ref(trait_def), name) {
        TraitMethodResolution::Selected(candidate) => candidate.method_type.resolve_to_nonoptional_fn(),
        TraitMethodResolution::Missing => return Err(missing()),
        TraitMethodResolution::Invalid(reason) => {
          return Err(CalcitErr::use_msg_stack_location_with_code(
            CalcitErrKind::Type,
            reason,
            "E_INVALID_TRAIT_SCHEMA",
            call_stack,
            location,
          ));
        }
        TraitMethodResolution::Ambiguous(_) => {
          return Err(CalcitErr::use_msg_stack_location_with_code(
            CalcitErrKind::Type,
            format!("ambiguous trait method `.{name}` on {}", receiver.describe()),
            "E_AMBIGUOUS_TRAIT_METHOD",
            call_stack,
            location,
          ));
        }
      };
      let result = signature.as_ref().map(|sig| sig.return_type.clone());
      let target = signature
        .as_ref()
        .filter(|sig| {
          (!requires_bool_return || matches!(sig.return_type.as_ref(), CalcitTypeAnnotation::Bool))
            && args.iter().enumerate().skip(1).all(|(i, arg)| {
              sig
                .arg_types
                .get(i)
                .or(sig.rest_type.as_ref())
                .is_some_and(|expected| resolve_type_value(arg, scope_types).is_some_and(|actual| actual.is_proven_for(expected)))
            })
        })
        .map(|_| PredicateTarget::Interface);
      (target, signature, result)
    }
    PredicateDispatch::Interface(_) => return Ok(None),
  };
  if let Some(signature) = signature {
    let arity = signature.call_arity();
    if args.len() < arity.min || arity.max.is_some_and(|max| args.len() > max) {
      return Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Arity,
        format!(
          "`.{name}` on {} cannot accept the {} arguments supplied by `{name}` (including the receiver)",
          receiver.describe(),
          args.len()
        ),
        "E_METHOD_ARITY",
        call_stack,
        location,
      ));
    }
  }
  if requires_bool_return
    && let Some(result) = result
    && !matches!(result.as_ref(), CalcitTypeAnnotation::Never)
    && !CalcitTypeAnnotation::Bool.is_compatible_with(&result)
  {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "`{name}` requires a Bool result, but `.{name}` on {} returns {}",
        receiver.describe(),
        result.describe()
      ),
      "E_FN_RETURN_TYPE_MISMATCH",
      call_stack,
      location,
    ));
  }
  Ok(selected)
}

fn public_attached_method_contract(
  value: &Calcit,
  receiver: &CalcitTypeAnnotation,
  method_name: &str,
  scope: &ScopeTypes,
) -> Option<StaticMethodContract> {
  use CalcitTypeAnnotation as T;
  match receiver {
    T::DynTrait(trait_def) => {
      let resolved = super::object_safety::resolve_dyn_trait_definition(trait_def, calcit::CORE_NS, Some(scope))
        .ok()
        .flatten()
        .unwrap_or_else(|| trait_def.clone());
      let contract = static_method_contract_with_impls(receiver, method_name, Some(std::slice::from_ref(&resolved)), None, Some(scope));
      contract.generics.is_empty().then_some(contract)
    }
    _ if receiver.open_family_name().is_some() || matches!(receiver, T::Nullable(..)) => None,
    _ => {
      let (_, attached) = nominal_impl_tables(receiver)?;
      if !type_inference::expr_has_complete_impls(value, receiver, scope) {
        return None;
      }
      if attached.iter().any(|imp| imp.get(method_name).is_some()) {
        let contract = static_method_contract_with_impls(receiver, method_name, None, Some(&attached), Some(scope));
        contract.generics.is_empty().then_some(contract)
      } else {
        None
      }
    }
  }
}

pub(super) fn public_collection_method_arg_type(
  value: &Calcit,
  receiver: &CalcitTypeAnnotation,
  method_name: &str,
  scope: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let contract = public_attached_method_contract(value, receiver, method_name, scope)?;
  contract.arg_types?.into_iter().next().or(contract.rest_type)
}

pub(super) fn public_collection_method_return_type(
  value: &Calcit,
  receiver: &CalcitTypeAnnotation,
  method_name: &str,
  scope: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let contract = public_attached_method_contract(value, receiver, method_name, scope)?;
  contract.return_type
}

pub(super) fn public_contains_key_type(
  value: &Calcit,
  receiver: &CalcitTypeAnnotation,
  scope: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  use CalcitTypeAnnotation as T;
  // A literal anonymous constructor has no attached impls. An AnyEnum
  // parameter, in contrast, can be a nominal Enum with its own key type.
  if matches!(value, Calcit::List(items) if matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeEnum)))) {
    return Some(Arc::new(T::Number));
  }
  match receiver {
    T::DynTrait(trait_def) => {
      let method = selected_trait_method(std::slice::from_ref(trait_def), "contains?")?;
      let signature = method.method_type.resolve_to_nonoptional_fn()?;
      signature.arg_types.get(1).or(signature.rest_type.as_ref()).cloned()
    }
    T::Map(k, _) | T::Set(k) => Some(k.clone()),
    T::List(_) | T::Tuple(_) | T::String => Some(Arc::new(T::Number)),
    _ if receiver.open_family_name().is_some() || matches!(receiver, T::Nullable(..)) => None,
    _ => {
      let (core, attached) = nominal_impl_tables(receiver)?;
      if !type_inference::expr_has_complete_impls(value, receiver, scope) {
        return None;
      }
      if attached.iter().any(|imp| imp.get("contains?").is_some()) {
        let contract = static_method_contract_with_impls(receiver, "contains?", None, Some(&attached), Some(scope));
        contract.arg_types?.into_iter().next().or(contract.rest_type)
      } else {
        (core == "&core-enum-impls").then(|| Arc::new(T::Number))
      }
    }
  }
}

pub(super) fn method_resolves_to_core_fn(receiver_type: &CalcitTypeAnnotation, method_name: &str, scope_types: &ScopeTypes) -> bool {
  if trait_list_for_receiver(receiver_type, scope_types).is_some() {
    return false;
  }
  let Some(impls) = get_impls_from_type(receiver_type) else {
    return false;
  };
  let Some(entry) = find_method_entry_for_type(receiver_type, &impls, method_name) else {
    return false;
  };
  match entry {
    Calcit::Import(import) => import.ns.as_ref() == calcit::CORE_NS && import.def.as_ref() == method_name,
    Calcit::Fn { info, .. } => info.def_ns.as_ref() == calcit::CORE_NS && info.name.as_ref() == method_name,
    _ => false,
  }
}

pub(super) fn method_resolves_to_core_pairs_map(receiver_type: &CalcitTypeAnnotation, scope_types: &ScopeTypes) -> bool {
  method_resolves_to_core_fn(receiver_type, "pairs-map", scope_types)
}

pub(super) fn find_method_entry_for_type<'a>(
  type_ref: &CalcitTypeAnnotation,
  impls: &'a [Arc<CalcitImpl>],
  name: &str,
) -> Option<&'a Calcit> {
  match resolve_impl_method(type_ref, impls, name) {
    ImplMethodResolution::Selected(candidate) => Some(candidate.entry),
    ImplMethodResolution::Ambiguous(_) | ImplMethodResolution::Missing => None,
  }
}

/// Describe the type for error messages
pub(super) fn describe_type(type_value: &CalcitTypeAnnotation) -> String {
  type_value.describe()
}
