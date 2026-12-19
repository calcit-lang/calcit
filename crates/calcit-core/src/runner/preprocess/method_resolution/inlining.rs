use super::super::*;

/// Guard declarations owned by the embedded core. User schemas are checked
/// against their bodies and published separately with the compiled definition.
pub(in super::super) fn bundled_predicate_guards() -> &'static HashMap<String, Arc<CalcitTypeAnnotation>> {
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
pub(in super::super) fn try_specialize_polymorphic_call(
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
  // Preserve the runtime `bool?` postcondition guard inside the dynamic
  // `calcit.core/empty?` and `calcit.core/contains?` fallback facades: a
  // dynamically dispatched receiver may implement a different trait whose
  // `.empty?`/`.contains?` returns a non-Bool value.
  let keep_runtime_bool_guard = fn_ns == calcit::CORE_NS
    && fn_def == "bool?"
    && matches!(
      receiver,
      Calcit::Local(local)
        if local.info.at_ns.as_ref() == calcit::CORE_NS && matches!(local.info.at_def.as_ref(), "empty?" | "contains?")
    );
  if !keep_runtime_bool_guard
    && bundled_predicate_guards().get(fn_def).is_some_and(|guard| {
      let Calcit::Tag(kind) = guard.to_calcit() else {
        return false;
      };
      let kind = kind.ref_str();
      let actual_kind = match receiver_type.as_ref() {
        T::Enum(_, _) => Some("enum"),
        T::Struct(_, _) => Some("struct"),
        T::StructDef(_) => Some("struct-def"),
        T::EnumDef(_) => Some("enum-def"),
        T::Fn(_) => Some("fn"),
        ty => ty.builtin_tag_name(),
      };
      // Preserve the set of predicates whose runtime calls can be elided.
      !matches!(kind, "symbol" | "cirru-quote" | "ref") && !matches!(receiver_type.as_ref(), T::Numeric(_)) && actual_kind == Some(kind)
    })
  {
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
  let core_def_name = resolve_checked_call_contract(fn_ns, fn_def, processed_args, scope_types)
    .and_then(|contract| {
      if let Some(CheckedCallLowering::CoreDef(def_name)) = contract.lowering {
        Some(def_name)
      } else {
        None
      }
    })
    .or_else(|| {
      if fn_ns == calcit::CORE_NS && fn_def == "map" && processed_args.len() == 2 {
        match receiver_type.as_ref() {
          T::List(_) => Some("&list:map"),
          T::Tuple(slots) if T::homogeneous_tuple_item(slots).is_some() => Some("&list:map"),
          T::Set(_) => Some("&set:map"),
          _ => None,
        }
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

  if fn_ns == calcit::CORE_NS
    && fn_def == "update"
    && processed_args.len() == 3
    && let Some(lowered) = lower_static_struct_update(processed_args, &receiver_type, scope_types, file_ns)
  {
    return Some(lowered);
  }

  let proc = match (fn_def, receiver_type.as_ref()) {
    // count
    ("count", T::List(_)) => NativeListCount,
    ("count", T::Map(_, _)) => NativeMapCount,
    ("count", T::Set(_)) => NativeSetCount,
    ("count", T::String) => NativeStrCount,
    ("count", T::Buffer) => NativeBufferCount,
    ("count", T::Enum(_, _)) => NativeEnumCount,
    ("count", T::Struct(_, _)) => NativeStructCount,
    // empty?
    ("empty?", T::List(_)) => NativeListEmpty,
    ("empty?", T::Map(_, _)) => NativeMapEmpty,
    ("empty?", T::Set(_)) => NativeSetEmpty,
    ("empty?", T::String) => NativeStrEmpty,
    // contains?
    ("contains?", T::List(_))
      if processed_args.len() == 2
        && processed_args
          .get(1)
          .and_then(|index| resolve_type_value(index, scope_types))
          .is_some_and(|index_type| matches!(index_type.as_ref(), T::Number)) =>
    {
      NativeListContains
    }
    ("contains?", T::String)
      if processed_args.len() == 2
        && processed_args
          .get(1)
          .and_then(|index| resolve_type_value(index, scope_types))
          .is_some_and(|index_type| matches!(index_type.as_ref(), T::Number)) =>
    {
      NativeStrContains
    }
    ("contains?", T::Map(_, _)) => NativeMapContains,
    ("contains?", T::Set(_)) => NativeSetIncludes,
    ("contains?", T::Struct(def, _))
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
    ("assoc", T::Enum(_, _)) => NativeEnumAssoc,
    ("assoc", T::Struct(_, _)) => NativeStructAssoc,
    // A nominal Struct reference is the same value family; lower it so the
    // field write is checked here instead of reaching the generic assoc.
    ("assoc", T::TypeRef(_, _)) if receiver_type.resolve_to_struct().is_some() => NativeStructAssoc,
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
pub(in super::super) fn qualify_trait_bound_method_call(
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

pub(in super::super) fn qualify_trait_bound_method_call_inner(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
) -> Option<Calcit> {
  let Calcit::Method(method_name, calcit::MethodKind::Invoke(inferred_receiver_type)) = head else {
    return None;
  };
  // `calcit.core/empty?` and `calcit.core/contains?` are dynamic fallback facades:
  // when invoked through a Dynamic function value, they must dispatch via the
  // receiver's actual `.empty?`/`.contains?` method (and run their `bool?` guard),
  // rather than bypassing custom user traits via `&trait-call`.
  if file_ns == calcit::CORE_NS && matches!((def_name, method_name.as_ref()), ("empty?", "empty?") | ("contains?", "contains?")) {
    return None;
  }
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
pub(in super::super) fn try_inline_method_call(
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
pub(in super::super) fn try_inline_trait_call(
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
      | CalcitTypeAnnotation::Nullable(_)
      | CalcitTypeAnnotation::TypeVar(_)
      | CalcitTypeAnnotation::DynTrait(_)
      | CalcitTypeAnnotation::TraitSet(_)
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
pub(in super::super) fn pick_callable_from_method_entry(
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
  let fixed_builtin =
    !matches!(receiver_type, CalcitTypeAnnotation::Nullable(_)) && core_impl_list_symbol_from_type_annotation(receiver_type).is_some();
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
pub(in super::super) fn nominal_callable_scope_name(receiver_type: &CalcitTypeAnnotation, target_ns: &str) -> Option<String> {
  let raw_name = match receiver_type {
    CalcitTypeAnnotation::TypeRef(path, _) => match path.rsplit_once('/') {
      Some((type_ns, name)) if type_ns != target_ns => format!("{type_ns}/{name}"),
      Some((_, name)) => name.to_owned(),
      None => path.to_string(),
    },
    CalcitTypeAnnotation::Struct(definition, _) => definition.name.ref_str().to_owned(),
    CalcitTypeAnnotation::Enum(definition, _) => definition.name().ref_str().to_owned(),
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
pub(in super::super) fn impl_method_schema(
  impl_value: &CalcitImpl,
  method_name: &str,
  fallback: &CalcitFn,
) -> Arc<CalcitTypeAnnotation> {
  if let Some(trait_def) = impl_value.origin()
    && let Some(method_idx) = trait_def.method_index(method_name)
    && let Some(method_type) = trait_def.method_types.get(method_idx)
  {
    if !impl_value.associated_types.is_empty() {
      return crate::builtins::structs::substitute_self_assoc_types(method_type, &impl_value.associated_types);
    }
    return method_type.clone();
  }
  Arc::new(CalcitTypeAnnotation::from_calcit_fn(fallback))
}

/// Rebuild compiler-owned function parameters while preserving markers and type evidence.
pub(in super::super) fn synthetic_fn_args(info: &CalcitFn, schema: &CalcitTypeAnnotation, synthetic_name: &str) -> Calcit {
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
pub(in super::super) fn nominal_callable_owner_deps(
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
pub(in super::super) fn synthesize_nominal_impl_callable(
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
      "E_INVALID_TRAIT_SCHEMA",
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
      "E_INVALID_TRAIT_SCHEMA",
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
pub(in super::super) fn static_struct_field_tag(field: &Calcit) -> Option<EdnTag> {
  match field {
    Calcit::Tag(tag) => Some(tag.to_owned()),
    Calcit::Str(name) => Some(EdnTag::from(name.as_ref())),
    _ => None,
  }
}

/// Lower `(update s :field f)` on a plain Struct with a statically known field
/// to indexed `&struct:nth` + `&struct:assoc-at`, evaluating `s` and `f` once
/// left-to-right. Generic structs keep their declared field type at compile
/// time instead of hitting runtime dynamic validation against `'T`.
fn lower_static_struct_update(
  args: &CalcitList,
  receiver_type: &Arc<CalcitTypeAnnotation>,
  scope_types: &ScopeTypes,
  file_ns: &str,
) -> Option<Calcit> {
  if !type_checking::is_direct_struct_receiver(receiver_type.as_ref())
    || receiver_type.has_attached_trait_impl(&calcit::CalcitTrait::new_reference("calcit.core/Updatable"))
  {
    return None;
  }
  let receiver = args.first()?;
  let Calcit::Tag(field_tag) = args.get(1)? else {
    return None;
  };
  let updater = args.get(2)?;
  let struct_def = receiver_type.resolve_to_struct()?;
  let idx = struct_def.index_of(field_tag.ref_str())?;
  let field_type = type_inference::resolve_struct_field_type(receiver_type.as_ref(), field_tag.ref_str())?;
  // Keep uninstantiated struct parameters on the dynamic path until resolved.
  if checked_call_contract::field_type_has_unbound_struct_var(&field_type, receiver_type.as_ref()) {
    return None;
  }
  let make_temp = |role: &str, ty: Arc<CalcitTypeAnnotation>| -> Calcit {
    static NEXT_TEMP: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
    let id = NEXT_TEMP.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let sym: Arc<str> = Arc::from(format!("%calcit$hyg$struct_update_{role}_{id}"));
    let idx = CalcitLocal::track_sym(&sym);
    Calcit::Local(CalcitLocal {
      idx,
      sym,
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from(file_ns),
        at_def: Arc::from(GENERATED_DEF),
      }),
      location: None,
      type_info: ty,
    })
  };
  let target_ref = match receiver {
    Calcit::Local(_) => receiver.to_owned(),
    _ => make_temp("target", receiver_type.clone()),
  };
  let updater_type = resolve_type_value(updater, scope_types)
    .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::from_function_parts(vec![field_type.clone()], field_type)));
  let updater_ref = match updater {
    Calcit::Local(_) => updater.to_owned(),
    _ => make_temp("fn", updater_type),
  };
  let read_field = generated_call(vec![
    Calcit::Proc(CalcitProc::NativeStructNth),
    target_ref.to_owned(),
    Calcit::Number(idx as f64),
    Calcit::Tag(field_tag.to_owned()),
  ]);
  let next_value = generated_call(vec![updater_ref.to_owned(), read_field]);
  let mut body = generated_call(vec![
    Calcit::Proc(CalcitProc::NativeStructAssocAt),
    target_ref.to_owned(),
    Calcit::Number(idx as f64),
    Calcit::Tag(field_tag.to_owned()),
    next_value,
  ]);
  if !matches!(updater, Calcit::Local(_)) {
    body = generated_let(updater_ref, updater.to_owned(), body, file_ns);
  }
  if !matches!(receiver, Calcit::Local(_)) {
    body = generated_let(target_ref, receiver.to_owned(), body, file_ns);
  }
  Some(body)
}

/// Share static field lowering between direct/core calls and resolved methods.
pub(in super::super) fn lower_static_struct_assoc(head: &Calcit, args: &CalcitList, scope_types: &ScopeTypes) -> Option<Vec<Calcit>> {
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

pub(in super::super) fn build_inlined_call(
  callable_head: Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
) -> Calcit {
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
