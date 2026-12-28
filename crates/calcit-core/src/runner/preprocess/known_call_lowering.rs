use super::*;

pub(super) fn literal_invocation_args(form: &Calcit, scope_defs: &HashSet<Arc<str>>) -> Option<CalcitList> {
  if matches!(form, Calcit::List(items) if matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if scope_defs.contains(sym))) {
    return None;
  }
  let items = extract_literal_list_items(form)?;
  if items.iter().any(|item| {
    matches!(item, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) || matches!(item, Calcit::Symbol { sym, .. } if sym.as_ref() == "&")
  }) {
    return None;
  }
  Some(CalcitList::from(items.into_iter().cloned().collect::<Vec<_>>().as_slice()))
}

pub(super) fn has_bound_generic_callback_input(
  annotation: &CalcitTypeAnnotation,
  bindings: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
) -> bool {
  if bindings.is_empty() {
    return false;
  }
  annotation.any_component(|part| {
    part.resolve_to_nonoptional_fn().is_some_and(|signature| {
      signature.arg_types.iter().chain(signature.rest_type.iter()).any(|input| {
        crate::calcit::type_annotation::free_type_variable_names(std::slice::from_ref(input))
          .iter()
          .any(|name| bindings.contains_key(name))
      })
    })
  })
}

pub(super) fn expand_offered_container_target(annotation: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  let expanded = CalcitTypeAnnotation::expand_value_type_aliases(annotation);
  match expanded.as_ref() {
    CalcitTypeAnnotation::Nullable(inner) => CalcitTypeAnnotation::expand_value_type_aliases(inner),
    _ => expanded,
  }
}

pub(super) fn resolve_offered_struct_hint(
  offered: Option<&Arc<CalcitTypeAnnotation>>,
) -> Option<(calcit::CalcitStructDef, Arc<CalcitTypeAnnotation>)> {
  let expanded = expand_offered_container_target(offered?);
  expanded.resolve_to_struct_with_ref().map(|(definition, _)| (definition, expanded))
}

pub(super) fn resolve_offered_map_hint(
  offered: Option<&Arc<CalcitTypeAnnotation>>,
) -> Option<(Arc<CalcitTypeAnnotation>, Arc<CalcitTypeAnnotation>)> {
  let expanded = expand_offered_container_target(offered?);
  match expanded.as_ref() {
    CalcitTypeAnnotation::Map(key, value) => Some((key.clone(), value.clone())),
    _ => None,
  }
}

pub(super) fn contextual_enum_payload_type(
  offered: Option<&Arc<CalcitTypeAnnotation>>,
  enum_def: &calcit::CalcitEnumDef,
  tag_name: &str,
  payload_index: usize,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let variant = enum_def.find_variant_by_name(tag_name)?;
  let payload = variant.payload_types().get(payload_index)?.clone();
  let mut expected = type_inference::resolve_enum_payload_type(enum_def, payload);
  if expected.contains_type_var()
    && let Some(offered_annotation) = offered
  {
    let expanded = expand_offered_container_target(offered_annotation);
    let offered_args = match expanded.as_ref() {
      CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => Some(args.as_slice()),
      _ => None,
    };
    if let Some((offered_def, _)) = expanded.resolve_to_enum_with_ref()
      && offered_def.same_nominal_definition(enum_def)
      && let Some(args) = offered_args
      && args.len() == enum_def.generics().len()
    {
      let bindings = enum_def
        .generics()
        .iter()
        .cloned()
        .zip(args.iter().cloned())
        .collect::<HashMap<_, _>>();
      let substituted = expected.substitute_type_vars(&bindings);
      if !matches!(substituted.as_ref(), CalcitTypeAnnotation::Dynamic) {
        expected = substituted;
      }
    }
  }
  if !expected.contains_type_var() {
    return Some(expected);
  }
  let CalcitTypeAnnotation::Fn(signature) = expected.as_ref() else {
    return None;
  };
  let concrete_inputs = signature.arg_types.iter().all(|arg| !arg.contains_type_var())
    && signature.rest_type.as_ref().is_none_or(|rest| !rest.contains_type_var());
  concrete_inputs.then(|| {
    let mut open_result = signature.as_ref().clone();
    open_result.return_type = calcit::DYNAMIC_TYPE.clone();
    Arc::new(CalcitTypeAnnotation::Fn(Arc::new(open_result)))
  })
}

pub(super) fn substitute_fn_inputs_only(
  signature: &CalcitFnTypeAnnotation,
  bindings: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
) -> Option<Arc<CalcitFnTypeAnnotation>> {
  let mut updated = signature.clone();
  let mut changed = false;
  for arg in &mut updated.arg_types {
    if arg.contains_type_var() {
      let next = arg.substitute_type_vars(bindings);
      if next != *arg {
        *arg = next;
        changed = true;
      }
    }
  }
  if let Some(rest) = &mut updated.rest_type
    && rest.contains_type_var()
  {
    let next = rest.substitute_type_vars(bindings);
    if next != *rest {
      *rest = next;
      changed = true;
    }
  }
  changed.then(|| Arc::new(updated))
}

/// Fill callback input types from `offered_bindings` without modifying the
/// callee's return contract, keeping strict return checks and proofs intact.
pub(super) fn offered_callback_inputs(
  bindings: Option<&HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>>,
  expected: Option<&Arc<CalcitTypeAnnotation>>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let bindings = bindings?;
  let expected = expected?;
  if let CalcitTypeAnnotation::Fn(signature) = expected.as_ref() {
    return substitute_fn_inputs_only(signature, bindings).map(|updated| Arc::new(CalcitTypeAnnotation::Fn(updated)));
  }
  if let Some(payload) = expected.option_payload()
    && let CalcitTypeAnnotation::Fn(signature) = payload.as_ref()
    && let Some(updated) = substitute_fn_inputs_only(signature, bindings)
  {
    let inner = Arc::new(CalcitTypeAnnotation::Fn(updated));
    return Some(match expected.as_ref() {
      CalcitTypeAnnotation::Enum(def, _) => Arc::new(CalcitTypeAnnotation::Enum(def.clone(), Arc::new(vec![inner]))),
      CalcitTypeAnnotation::TypeRef(name, _) => Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), Arc::new(vec![inner]))),
      _ => return None,
    });
  }
  None
}

pub(super) type TypeArgPair<'a> = (&'a [Arc<CalcitTypeAnnotation>], &'a [Arc<CalcitTypeAnnotation>]);

pub(super) fn nominal_pair_args<'a>(
  actual: &'a Arc<CalcitTypeAnnotation>,
  expected: &'a Arc<CalcitTypeAnnotation>,
) -> Option<TypeArgPair<'a>> {
  let a = expand_offered_container_target(actual);
  let e = expand_offered_container_target(expected);
  let slice = |ann: &CalcitTypeAnnotation| match ann {
    CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => {
      Some(args.len())
    }
    _ => None,
  };
  let (Some(a_len), Some(e_len)) = (slice(a.as_ref()), slice(e.as_ref())) else {
    return None;
  };
  if a_len != e_len {
    return None;
  }
  let matches_nominal = if let (Some((ad, _)), Some((ed, _))) = (a.resolve_to_enum_with_ref(), e.resolve_to_enum_with_ref()) {
    ad.same_nominal_definition(&ed)
  } else if let (Some((ad, _)), Some((ed, _))) = (a.resolve_to_struct_with_ref(), e.resolve_to_struct_with_ref()) {
    ad.same_nominal_definition(&ed)
  } else if let (CalcitTypeAnnotation::TypeRef(an, _), CalcitTypeAnnotation::TypeRef(en, _)) = (a.as_ref(), e.as_ref()) {
    an.trim_start_matches('\'') == en.trim_start_matches('\'')
  } else {
    false
  };
  if !matches_nominal {
    return None;
  }
  let raw_args = |ann: &'a CalcitTypeAnnotation| -> Option<&'a [Arc<CalcitTypeAnnotation>]> {
    match ann {
      CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => {
        Some(args.as_slice())
      }
      _ => None,
    }
  };
  match (raw_args(actual.as_ref()), raw_args(expected.as_ref())) {
    (Some(aa), Some(ea)) if aa.len() == ea.len() => Some((aa, ea)),
    _ => None,
  }
}

pub(super) fn stage_contextual_bindings(
  offered: &Arc<CalcitTypeAnnotation>,
  pattern: &Arc<CalcitTypeAnnotation>,
  bindings: &mut HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
) -> bool {
  match (offered.as_ref(), pattern.as_ref()) {
    (_, CalcitTypeAnnotation::TypeVar(name)) => {
      if offered.contains_type_var() || matches!(offered.as_ref(), CalcitTypeAnnotation::Dynamic) {
        return true;
      }
      if let Some(prev) = bindings.get(name) {
        return prev == offered;
      }
      bindings.insert(name.clone(), offered.clone());
      true
    }
    (CalcitTypeAnnotation::List(a), CalcitTypeAnnotation::List(p))
    | (CalcitTypeAnnotation::Set(a), CalcitTypeAnnotation::Set(p))
    | (CalcitTypeAnnotation::Ref(a, _), CalcitTypeAnnotation::Ref(p, _))
    | (CalcitTypeAnnotation::Nullable(a), CalcitTypeAnnotation::Nullable(p)) => stage_contextual_bindings(a, p, bindings),
    (CalcitTypeAnnotation::Map(ak, av), CalcitTypeAnnotation::Map(pk, pv)) => {
      stage_contextual_bindings(ak, pk, bindings) && stage_contextual_bindings(av, pv, bindings)
    }
    (CalcitTypeAnnotation::Tuple(aa), CalcitTypeAnnotation::Tuple(pa)) if aa.len() == pa.len() => {
      aa.iter().zip(pa.iter()).all(|(a, p)| stage_contextual_bindings(a, p, bindings))
    }
    (CalcitTypeAnnotation::Fn(a), CalcitTypeAnnotation::Fn(p)) if a.arg_types.len() == p.arg_types.len() => {
      let rest_ok = match (&a.rest_type, &p.rest_type) {
        (Some(a_rest), Some(p_rest)) => stage_contextual_bindings(a_rest, p_rest, bindings),
        (None, None) => true,
        _ => false,
      };
      a.arg_types
        .iter()
        .zip(p.arg_types.iter())
        .all(|(a_arg, p_arg)| stage_contextual_bindings(a_arg, p_arg, bindings))
        && rest_ok
        && stage_contextual_bindings(&a.return_type, &p.return_type, bindings)
    }
    _ => {
      if let Some((aa, pa)) = nominal_pair_args(offered, pattern) {
        aa.iter().zip(pa.iter()).all(|(a, p)| stage_contextual_bindings(a, p, bindings))
      } else {
        offered == pattern || !pattern.contains_type_var()
      }
    }
  }
}

pub(super) fn contextual_offered_result_bindings(
  offered: Option<&Arc<CalcitTypeAnnotation>>,
  pattern: &Arc<CalcitTypeAnnotation>,
) -> Option<HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>> {
  let offered = offered?;
  if !pattern.contains_type_var() {
    return None;
  }
  if let Some(bindings) = offered_result_bindings(Some(offered), pattern) {
    return Some(bindings);
  }
  let mut staged = HashMap::new();
  (stage_contextual_bindings(offered, pattern, &mut staged) && !staged.is_empty()).then_some(staged)
}

/// Include generics shared between wrapped callback parameters (`Option<Fn>`,
/// `List<Fn>`, `Map<K, Fn>`, `Result<Fn, E>`) and later ordinary arguments.
pub(super) fn pregathered_call_generics(
  generics: &[Arc<str>],
  arguments: &[Arc<CalcitTypeAnnotation>],
  rest: Option<&Arc<CalcitTypeAnnotation>>,
) -> HashSet<Arc<str>> {
  let mut pregathered = pregathered_callback_generics(generics, arguments, rest);
  let names = |annotation: &Arc<CalcitTypeAnnotation>| {
    crate::calcit::type_annotation::free_type_variable_names(std::slice::from_ref(annotation))
      .into_iter()
      .filter(|name| generics.contains(name))
      .collect::<Vec<_>>()
  };
  let with_rest = arguments.iter().chain(rest).collect::<Vec<_>>();
  for (index, argument) in with_rest.iter().enumerate() {
    if !argument.any_component(|part| part.resolve_to_nonoptional_fn().is_some()) {
      continue;
    }
    let later = with_rest
      .iter()
      .skip(index + 1)
      .filter(|later| !later.any_component(|part| part.resolve_to_nonoptional_fn().is_some()))
      .flat_map(|later| names(later))
      .collect::<HashSet<_>>();
    pregathered.extend(names(argument).into_iter().filter(|name| later.contains(name)));
  }
  pregathered
}

/// Resolve the effective parameter type at `arg_idx`, unwrapping `Variadic` and
/// falling back to `rest_type` for arguments past the fixed parameter list.
pub(super) fn expected_param_type_at(
  arg_types: &[Arc<CalcitTypeAnnotation>],
  rest_type: Option<&Arc<CalcitTypeAnnotation>>,
  arg_idx: usize,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let raw = arg_types.get(arg_idx).or(rest_type).or_else(|| {
    arg_types
      .last()
      .filter(|last| matches!(last.as_ref(), CalcitTypeAnnotation::Variadic(_)))
  })?;
  Some(match raw.as_ref() {
    CalcitTypeAnnotation::Variadic(inner) => inner.clone(),
    _ => raw.clone(),
  })
}

enum UnpreprocessedConstructorHead {
  CoreSome,
  Enum(Arc<calcit::CalcitEnumDef>),
  Struct(Arc<calcit::CalcitStructDef>),
  /// Fallback for well-known core generic enum constructors (`Option`, `Result`)
  /// when core source is not loaded (e.g. isolated unit tests).
  GenericEnumFallback,
}

fn resolve_type_def_from_ns_def(ns: &str, def: &str) -> Option<UnpreprocessedConstructorHead> {
  let code = program::lookup_def_code(ns, def)?;
  match calcit::type_annotation::resolve_type_def_from_code(&code)? {
    Calcit::EnumDef(enum_def) => Some(UnpreprocessedConstructorHead::Enum(enum_def)),
    Calcit::StructDef(struct_def) => Some(UnpreprocessedConstructorHead::Struct(struct_def)),
    _ => None,
  }
}

fn resolve_unpreprocessed_constructor_head(
  head: &Calcit,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &ScopeTypes,
) -> Option<UnpreprocessedConstructorHead> {
  match head {
    Calcit::EnumDef(enum_def) => Some(UnpreprocessedConstructorHead::Enum(enum_def.clone())),
    Calcit::StructDef(struct_def) => Some(UnpreprocessedConstructorHead::Struct(struct_def.clone())),
    Calcit::Import(CalcitImport { ns, def, .. }) => {
      if ns.as_ref() == calcit::CORE_NS && def.as_ref() == "Some" {
        return Some(UnpreprocessedConstructorHead::CoreSome);
      }
      resolve_type_def_from_ns_def(ns, def).or_else(|| {
        (ns.as_ref() == calcit::CORE_NS && matches!(def.as_ref(), "Option" | "Result"))
          .then_some(UnpreprocessedConstructorHead::GenericEnumFallback)
      })
    }
    Calcit::Local(local) => match scope_types.get(&local.sym).map(Arc::as_ref) {
      Some(CalcitTypeAnnotation::EnumDef(enum_def)) => Some(UnpreprocessedConstructorHead::Enum(enum_def.clone())),
      Some(CalcitTypeAnnotation::StructDef(struct_def)) => Some(UnpreprocessedConstructorHead::Struct(struct_def.clone())),
      _ => None,
    },
    Calcit::Symbol { sym, info, .. } => {
      if scope_defs.contains(sym) {
        return match scope_types.get(sym).map(Arc::as_ref) {
          Some(CalcitTypeAnnotation::EnumDef(enum_def)) => Some(UnpreprocessedConstructorHead::Enum(enum_def.clone())),
          Some(CalcitTypeAnnotation::StructDef(struct_def)) => Some(UnpreprocessedConstructorHead::Struct(struct_def.clone())),
          _ => None,
        };
      }
      if let Some((ns_alias, def_part)) = sym.split_once('/') {
        let target_ns = program::lookup_ns_target_in_import(&info.at_ns, ns_alias).unwrap_or_else(|| Arc::from(ns_alias));
        if target_ns.as_ref() == calcit::CORE_NS && def_part == "Some" {
          return Some(UnpreprocessedConstructorHead::CoreSome);
        }
        return resolve_type_def_from_ns_def(&target_ns, def_part).or_else(|| {
          (target_ns.as_ref() == calcit::CORE_NS && matches!(def_part, "Option" | "Result"))
            .then_some(UnpreprocessedConstructorHead::GenericEnumFallback)
        });
      }
      if sym.as_ref() == "Some" && !program::has_def_code(&info.at_ns, "Some") {
        return Some(UnpreprocessedConstructorHead::CoreSome);
      }
      resolve_type_def_from_ns_def(calcit::CORE_NS, sym)
        .or_else(|| resolve_type_def_from_ns_def(&info.at_ns, sym))
        .or_else(|| {
          program::lookup_def_target_in_import(&info.at_ns, sym).and_then(|target_ns| resolve_type_def_from_ns_def(&target_ns, sym))
        })
        .or_else(|| {
          (!program::has_def_code(&info.at_ns, sym) && matches!(sym.as_ref(), "Option" | "Result"))
            .then_some(UnpreprocessedConstructorHead::GenericEnumFallback)
        })
    }
    _ => None,
  }
}

fn enum_constructor_needs_generic_context(
  enum_def: &calcit::CalcitEnumDef,
  tag_arg: Option<&Calcit>,
  payloads: &[Calcit],
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &ScopeTypes,
) -> bool {
  if enum_def.generics().is_empty() {
    return false;
  }
  let Some(Calcit::Tag(tag)) = tag_arg else {
    return false;
  };
  let Some(variant) = enum_def.find_variant(tag) else {
    return false;
  };
  if variant.payload_types().is_empty() && payloads.is_empty() {
    return true;
  }
  payloads.iter().enumerate().any(|(idx, payload)| {
    variant.payload_types().get(idx).is_some_and(|ty| ty.contains_type_var())
      && expr_needs_generic_context(payload, scope_defs, scope_types)
  })
}

fn struct_constructor_needs_generic_context<'a>(
  struct_def: &calcit::CalcitStructDef,
  pairs: impl Iterator<Item = (&'a Calcit, &'a Calcit)>,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &ScopeTypes,
) -> bool {
  if struct_def.generics.is_empty() {
    return false;
  }
  pairs.into_iter().any(|(key_expr, val_expr)| {
    let Calcit::Tag(key) = key_expr else {
      return false;
    };
    let Some(idx) = struct_def.fields.iter().position(|f| f == key) else {
      return false;
    };
    struct_def.field_types.get(idx).is_some_and(|ty| ty.contains_type_var())
      && expr_needs_generic_context(val_expr, scope_defs, scope_types)
  })
}

fn constructor_call_needs_generic_context(
  head: &Calcit,
  args: &[&Calcit],
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &ScopeTypes,
) -> bool {
  let recurse = |sub: &Calcit| expr_needs_generic_context(sub, scope_defs, scope_types);
  match resolve_unpreprocessed_constructor_head(head, scope_defs, scope_types) {
    Some(UnpreprocessedConstructorHead::CoreSome) => args.len() == 1 && recurse(args[0]),
    Some(UnpreprocessedConstructorHead::Enum(enum_def)) => {
      let payloads: Vec<Calcit> = args.iter().skip(1).map(|item| (*item).clone()).collect();
      enum_constructor_needs_generic_context(&enum_def, args.first().copied(), &payloads, scope_defs, scope_types)
    }
    Some(UnpreprocessedConstructorHead::GenericEnumFallback) => {
      matches!(args.first(), Some(Calcit::Tag(_))) && (args.len() == 1 || args.iter().skip(1).any(|item| recurse(item)))
    }
    Some(UnpreprocessedConstructorHead::Struct(struct_def)) => {
      let (chunks, _) = args.as_chunks::<2>();
      let pairs = chunks.iter().map(|&[key, val]| (key, val));
      struct_constructor_needs_generic_context(&struct_def, pairs, scope_defs, scope_types)
    }
    None => false,
  }
}

/// Returns true when an unpreprocessed expression depends on an expected type
/// from outer generic context (e.g. bare tags `:red`, empty containers `([])`,
/// `None`, generic enum/struct constructors like `(Some :red)`,
/// `(Result :ok :red)`, `(Box :val :red)`, or control-flow/container forms
/// wrapping them).
pub(super) fn expr_needs_generic_context(expr: &Calcit, scope_defs: &HashSet<Arc<str>>, scope_types: &ScopeTypes) -> bool {
  match expr {
    Calcit::Tag(_) => true,
    Calcit::Symbol { sym, .. } if sym.as_ref() == "None" && !scope_defs.contains("None") => true,
    Calcit::Map(m) => m.is_empty(),
    Calcit::Set(s) => s.is_empty(),
    Calcit::List(items) if items.is_empty() => true,
    Calcit::List(items) => {
      let Some(head) = items.first() else {
        return true;
      };
      let recurse = |sub: &Calcit| expr_needs_generic_context(sub, scope_defs, scope_types);
      match head {
        Calcit::Symbol { sym, .. } if !scope_defs.contains(sym) => match sym.as_ref() {
          "[]" | "#{}" => items.len() == 1 || items.iter().skip(1).any(recurse),
          "{}" => {
            items.len() == 1
              || items.iter().skip(1).any(|pair| match pair {
                Calcit::List(kv) => kv.get(1).is_some_and(recurse),
                _ => false,
              })
          }
          "&{}" => items.len() == 1 || items.iter().skip(2).step_by(2).any(recurse),
          "if" => items.get(2).is_some_and(recurse) || items.get(3).is_some_and(recurse),
          "either" | "when" => items.iter().skip(2).any(recurse),
          "let" | "&let" | "do" => items.iter().last().is_some_and(recurse),
          "match" | "case" => items.iter().skip(2).any(|arm| match arm {
            Calcit::List(arm_items) => arm_items.iter().last().is_some_and(recurse),
            other => recurse(other),
          }),
          "%::" => {
            let Some(target) = items.get(1) else {
              return false;
            };
            let rest: Vec<&Calcit> = items.iter().skip(2).collect();
            constructor_call_needs_generic_context(target, &rest, scope_defs, scope_types)
          }
          "%{}" => {
            let Some(target) = items.get(1) else {
              return false;
            };
            let Some(UnpreprocessedConstructorHead::Struct(struct_def)) =
              resolve_unpreprocessed_constructor_head(target, scope_defs, scope_types)
            else {
              return false;
            };
            let pairs = items.iter().skip(2).filter_map(|entry| match entry {
              Calcit::List(kv) if kv.len() == 2 => Some((&kv[0], &kv[1])),
              _ => None,
            });
            struct_constructor_needs_generic_context(&struct_def, pairs, scope_defs, scope_types)
          }
          _ => {
            let rest: Vec<&Calcit> = items.iter().skip(1).collect();
            constructor_call_needs_generic_context(head, &rest, scope_defs, scope_types)
          }
        },
        Calcit::Proc(CalcitProc::List | CalcitProc::Set) => items.len() == 1 || items.iter().skip(1).any(recurse),
        Calcit::Proc(CalcitProc::NativeMap) => items.len() == 1 || items.iter().skip(2).step_by(2).any(recurse),
        Calcit::Proc(CalcitProc::NativeNamedEnumNew | CalcitProc::NativeStruct) => {
          let Some(target) = items.get(1) else {
            return false;
          };
          let rest: Vec<&Calcit> = items.iter().skip(2).collect();
          constructor_call_needs_generic_context(target, &rest, scope_defs, scope_types)
        }
        Calcit::Syntax(CalcitSyntax::If, _) => items.get(2).is_some_and(recurse) || items.get(3).is_some_and(recurse),
        Calcit::Syntax(CalcitSyntax::CoreLet, _) => items.iter().last().is_some_and(recurse),
        _ => {
          let rest: Vec<&Calcit> = items.iter().skip(1).collect();
          constructor_call_needs_generic_context(head, &rest, scope_defs, scope_types)
        }
      }
    }
    _ => false,
  }
}

/// Order call arguments into two passes when contextual generic typing is active:
/// Pass 1 preprocesses independently typed arguments first so they establish
/// concrete type-variable bindings; Pass 2 preprocesses contextual arguments
/// (such as bare tag literals or generic constructors with contextual payloads)
/// with those bindings already resolved, regardless of operand order (#3179).
#[allow(clippy::too_many_arguments)]
pub(super) fn compute_generic_arg_preprocess_order(
  args: &CalcitList,
  generics: &[Arc<str>],
  arg_types: &[Arc<CalcitTypeAnnotation>],
  rest_type: Option<&Arc<CalcitTypeAnnotation>>,
  pre_bindings: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  contextual_enabled: bool,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &ScopeTypes,
) -> (Vec<usize>, bool) {
  let default_order: Vec<usize> = (0..args.len()).collect();
  if !contextual_enabled
    || generics.is_empty()
    || args.len() < 2
    || args.iter().any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
  {
    return (default_order, false);
  }

  let unbound_callee_vars = |expected: &Arc<CalcitTypeAnnotation>| -> Vec<Arc<str>> {
    let substituted = expected.substitute_type_vars(pre_bindings);
    crate::calcit::type_annotation::free_type_variable_names(std::slice::from_ref(&substituted))
      .into_iter()
      .filter(|name| generics.contains(name))
      .collect()
  };

  let mut candidate_deferred = vec![false; args.len()];
  let mut candidate_vars: Vec<Vec<Arc<str>>> = vec![Vec::new(); args.len()];
  let mut independent_vars: HashSet<Arc<str>> = HashSet::new();

  for (idx, arg) in args.iter().enumerate() {
    let Some(expected) = expected_param_type_at(arg_types, rest_type, idx) else {
      continue;
    };
    let vars = unbound_callee_vars(&expected);
    if vars.is_empty() {
      continue;
    }
    if expr_needs_generic_context(arg, scope_defs, scope_types) {
      candidate_deferred[idx] = true;
      candidate_vars[idx] = vars;
    } else if !expected.any_component(|part| part.resolve_to_nonoptional_fn().is_some()) {
      independent_vars.extend(vars);
    }
  }

  if independent_vars.is_empty() {
    return (default_order, false);
  }

  let mut pass1 = Vec::with_capacity(args.len());
  let mut pass2 = Vec::new();
  for idx in 0..args.len() {
    if candidate_deferred[idx] && candidate_vars[idx].iter().any(|v| independent_vars.contains(v)) {
      pass2.push(idx);
    } else {
      pass1.push(idx);
    }
  }

  if pass2.is_empty() {
    return (default_order, false);
  }

  pass1.extend(pass2);
  let reordered = pass1.iter().enumerate().any(|(pos, &idx)| pos != idx);
  (pass1, reordered)
}

/// Keep function-contract temporaries off the recursive macro/syntax path.
#[inline(never)]
pub(super) fn preprocess_known_function_call(
  info: Arc<CalcitFn>,
  head_form: Calcit,
  args: CalcitList,
  call_info: &CallTypeCheckInfo,
  ctx: PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  let PreprocessContext {
    scope_defs,
    scope_types,
    file_ns,
    check_warnings,
    call_stack,
    ..
  } = ctx;
  let def_name = call_info.def_name;
  let call_location = call_info.call_location.clone();
  match &*info.args {
    CalcitFnArgs::MarkedArgs(xs) => {
      check_fn_marked_args(
        xs,
        &info.arg_types,
        &args,
        file_ns,
        &info.name,
        def_name,
        call_location.clone(),
        check_warnings,
      );
    }
    CalcitFnArgs::Args(xs) => {
      check_fn_args(
        xs,
        &info.arg_types,
        &args,
        file_ns,
        &info.name,
        def_name,
        call_location.clone(),
        check_warnings,
      );
    }
  }
  let mut ys = CalcitList::new_inner_from(std::slice::from_ref(&head_form));
  let mut has_spread = false;
  let checked_contract = resolve_checked_call_contract(&info.def_ns, &info.name, &args, scope_types);
  if checked_contract.as_ref().is_some_and(|contract| contract.expected_types.is_some()) {
    explicit_open::note_callee_use(&head_form);
  }
  let preprocessing_expected_types = checked_contract
    .as_ref()
    .and_then(|contract| contract.expected_types.as_deref())
    .unwrap_or(&info.arg_types);
  let has_open_callback_input = |annotation: &Arc<CalcitTypeAnnotation>| {
    annotation
      .resolve_to_nonoptional_fn()
      .is_some_and(|signature| signature.arg_types.iter().any(|input| contains_dynamic_type(input.as_ref())))
  };
  let declared_callback_contract = info.arg_types.iter().any(has_open_callback_input)
    && (matches!(
      program::lookup_def_schema(&info.def_ns, &info.name).as_ref(),
      CalcitTypeAnnotation::Fn(_)
    ) || program::lookup_def_code(&info.def_ns, &info.name).is_some_and(|source| {
      let Calcit::List(forms) = source else { return false };
      let body_start = match forms.first().and_then(source_callable_name) {
        Some("defn") => 3,
        Some("fn") => 2,
        _ => return false,
      };
      forms
        .iter()
        .skip(body_start)
        .any(|form| CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form(form).is_some())
    }));
  let mut preprocessing_type_bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  // The type this call is expected to produce, kept to read the callee's
  // result variables from it (#2733).
  let offered_result = offered_call_result();
  // A later ordinary argument can be the only evidence for a type variable
  // returned by an earlier callback (for example `Fn() -> T, T`). Gather that
  // evidence before constructing callback context so the callback body cannot
  // choose the caller's T just because it appears first in source order.
  let pregathered = pregathered_call_generics(&info.generics, &info.arg_types, info.rest_type.as_ref());
  if contextual_generic_typing_enabled()
    && !info.generics.is_empty()
    && !pregathered.is_empty()
    && !args.iter().any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
  {
    let output_only = pregathered;
    for (arg_idx, arg) in args.iter().enumerate() {
      let Some(expected) = info.arg_types.get(arg_idx).or(info.rest_type.as_ref()) else {
        continue;
      };
      if expected.any_component(|part| part.resolve_to_nonoptional_fn().is_some())
        || empty_container_has_no_type_evidence(arg, expected.as_ref())
      {
        continue;
      }
      let Some(actual) = resolve_type_value(arg, scope_types) else {
        continue;
      };
      if actual.contains_type_var() || matches!(actual.as_ref(), CalcitTypeAnnotation::Dynamic) {
        continue;
      }
      let mut candidate = preprocessing_type_bindings.clone();
      if actual.as_ref().prove_with_bindings(expected.as_ref(), &mut candidate).is_proven()
        && candidate.keys().all(|name| info.generics.contains(name))
      {
        candidate.retain(|name, _| preprocessing_type_bindings.contains_key(name) || output_only.contains(name));
        preprocessing_type_bindings = candidate;
      }
    }
  }

  // Process arguments with type-aware preprocessing for Fn-typed params.
  // A Fn-typed parameter offers its contract to the argument, so an inline
  // lambda there takes its parameter types from it.
  // For generic calls, preprocess independently typed arguments before
  // contextual arguments (such as bare tag literals) so operand order does
  // not affect type-variable resolution (#3179).
  let (arg_order, _reordered) = compute_generic_arg_preprocess_order(
    &args,
    &info.generics,
    &info.arg_types,
    info.rest_type.as_ref(),
    &preprocessing_type_bindings,
    contextual_generic_typing_enabled(),
    scope_defs,
    scope_types,
  );
  let mut processed_args: Vec<Option<Calcit>> = vec![None; args.len()];
  for arg_idx in arg_order {
    let a = &args[arg_idx];
    if let Calcit::Syntax(CalcitSyntax::ArgSpread, _) = a {
      has_spread = true;
      processed_args[arg_idx] = Some(a.to_owned());
      continue;
    }

    // Recompute receiver-specialized contracts after earlier arguments have
    // been preprocessed. Raw collection literals may not expose K/V until
    // this point, while a following inline callback needs those concrete
    // types during its own preprocessing.
    let can_refresh_checked_contract =
      checked_call_contract_arity(&info.def_ns, &info.name).is_some_and(|required_arity| args.len() == required_arity);
    let can_refresh_core_types = type_checking::core_callback_refresh_arity(&info) == Some(args.len());
    let callee_cases_schema = match program::lookup_def_schema(&info.def_ns, &info.name).as_ref() {
      CalcitTypeAnnotation::Fn(fn_annot) if !fn_annot.cases.is_empty() => Some(fn_annot.clone()),
      _ => None,
    };
    let can_refresh_cases = callee_cases_schema.is_some();
    let staged_args = if arg_idx > 0 && (can_refresh_checked_contract || can_refresh_core_types || can_refresh_cases) {
      let contextual_arg = resolve_callback_constructor(a, scope_defs, scope_types, file_ns, check_warnings, call_stack)?;
      let staged_values = args
        .iter()
        .enumerate()
        .map(|(idx, original)| {
          if idx == arg_idx {
            contextual_arg.clone()
          } else if let Some(done) = processed_args[idx].as_ref() {
            done.clone()
          } else {
            original.clone()
          }
        })
        .collect::<Vec<_>>();
      Some(CalcitList::from(staged_values.as_slice()))
    } else {
      None
    };
    let refreshed_checked_contract = if can_refresh_checked_contract {
      staged_args
        .as_ref()
        .and_then(|staged| resolve_checked_call_contract(&info.def_ns, &info.name, staged, scope_types))
    } else {
      None
    };
    let refreshed_core_types = if can_refresh_core_types {
      staged_args
        .as_ref()
        .and_then(|staged| type_checking::specialize_core_callback_expected_types(info.as_ref(), staged, scope_types, &info.arg_types))
    } else {
      None
    };
    let refreshed_case = if refreshed_checked_contract.is_none()
      && refreshed_core_types.is_none()
      && let Some(schema) = callee_cases_schema.as_ref()
      && let Some(staged) = staged_args.as_ref()
    {
      select_fn_case(schema, &info.def_ns, staged, scope_types).and_then(|case| {
        let expected = instantiate_fn_case_expected_types(&case, &info.def_ns, staged, scope_types)?;
        Some((case, expected))
      })
    } else {
      None
    };
    let active_expected_types = refreshed_checked_contract
      .as_ref()
      .and_then(|contract| contract.expected_types.as_deref())
      .or(refreshed_core_types.as_deref())
      .or_else(|| refreshed_case.as_ref().map(|(_, expected)| expected.as_slice()))
      .unwrap_or(preprocessing_expected_types);
    if refreshed_checked_contract
      .as_ref()
      .is_some_and(|contract| contract.expected_types.is_some())
      || refreshed_core_types.is_some()
      || refreshed_case
        .as_ref()
        .is_some_and(|(_, expected)| expected.iter().any(|annotation| annotation.resolve_to_nonoptional_fn().is_some()))
    {
      explicit_open::note_callee_use(&head_form);
    }

    // Set expected fn type hint if this arg position has a Fn-typed param
    let expected_type = expected_param_type_at(
      active_expected_types,
      (!has_spread && contextual_generic_typing_enabled())
        .then_some(info.rest_type.as_ref())
        .flatten(),
      arg_idx,
    )
    .and_then(|expected| {
      let expected = if contextual_generic_typing_enabled() {
        expected.substitute_type_vars_with_where_bounds(&preprocessing_type_bindings, &info.where_bounds)
      } else {
        // Without contextual generic typing, `preprocessing_type_bindings` is not populated.
        // If a callback parameter uses a callee-owned associated-type projection (e.g. `T::Item`),
        // project it from the already-processed receiver when concrete (excluding syntax lists),
        // and otherwise drop the offer so an uninstantiated `T::Item` never leaks into a lambda.
        let has_uninstantiated_assoc = |candidate: &CalcitTypeAnnotation| {
          candidate.resolve_to_fn().is_some_and(|signature| {
            signature.arg_types.iter().chain(signature.rest_type.iter()).any(|input| {
              input.any_component(|node| {
                matches!(node, CalcitTypeAnnotation::AssocType(base, _, _)
                if matches!(base.as_ref(), CalcitTypeAnnotation::TypeVar(name)
                  if info.generics.iter().any(|g| {
                    crate::calcit::type_annotation::source_type_variable(g)
                      == crate::calcit::type_annotation::source_type_variable(name)
                  })))
              })
            })
          })
        };
        if has_uninstantiated_assoc(expected.as_ref()) {
          let projected = if arg_idx > 0
            && let Some(first_arg) = processed_args.first().and_then(Option::as_ref)
            && let Some(CalcitTypeAnnotation::TypeVar(param0)) = info.arg_types.first().map(Arc::as_ref)
            && let Some(actual0) = resolve_type_value(first_arg, scope_types)
            && !matches!(actual0.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_))
            && !matches!(actual0.as_ref(), CalcitTypeAnnotation::List(item) if checked_call_contract::is_syntax_member(item))
          {
            let mut one_binding = HashMap::new();
            one_binding.insert(param0.clone(), actual0);
            let candidate = expected.substitute_type_vars_with_where_bounds(&one_binding, &info.where_bounds);
            (!has_uninstantiated_assoc(candidate.as_ref()) && !has_open_callback_input(&candidate)).then_some(candidate)
          } else {
            None
          };
          projected?
        } else {
          expected
        }
      };
      // Nominal names in the callee schema resolve in its declaration namespace, not the caller's (#2027).
      Some(resolve_namespace_type_refs_for_body(expected, &info.def_ns))
    });
    let mut callback_output_binders = if let Some((case, _)) = refreshed_case.as_ref() {
      case.generics.as_ref().clone()
    } else if refreshed_checked_contract.is_none() {
      info.generics.as_ref().clone()
    } else {
      vec![]
    };
    if let Some(contract) = refreshed_checked_contract.as_ref() {
      let contract_outputs = crate::calcit::type_annotation::free_type_variable_names(std::slice::from_ref(&contract.return_type));
      for signature in contract
        .expected_types
        .iter()
        .flatten()
        .filter_map(|expected| expected.as_function())
      {
        for binder in crate::calcit::type_annotation::free_type_variable_names(std::slice::from_ref(&signature.return_type)) {
          // A single callback also owns a provisional output slot. Captured
          // lexical variables already have identities and must stay rigid;
          // their source spelling cannot make them callee-owned outputs.
          if crate::calcit::type_annotation::source_type_variable(&binder) == binder.as_ref()
            && contract_outputs.contains(&binder)
            && !callback_output_binders.contains(&binder)
          {
            callback_output_binders.push(binder);
          }
        }
      }
    }

    HostSinkFrame::set_current_arg_host_nullish(!has_spread && expected_type.as_ref().is_some_and(is_js_nullish_param));
    // A callback's declared input is evidence, including an explicit
    // open payload or a generic input fixed by an earlier argument.
    // Do not relabel an inferred callable placeholder.
    let bound_generic_callback_inputs = info
      .arg_types
      .get(arg_idx)
      .is_some_and(|annotation| has_bound_generic_callback_input(annotation, &preprocessing_type_bindings));
    let member_inputs = refreshed_core_types.is_some()
      || refreshed_case.is_some()
      || bound_generic_callback_inputs
      || (declared_callback_contract && info.arg_types.get(arg_idx).is_some_and(has_open_callback_input));
    let warnings_before = check_warnings.borrow().len();
    // A core parameter that the receiver fixes (the field type in `assoc` on
    // a struct) also types the members of a literal written there (#2733).
    let receiver_fixed = if info.def_ns.as_ref() == calcit::CORE_NS
      && !has_spread
      && matches!(a, Calcit::List(_))
      && expected_type
        .as_ref()
        .is_none_or(|expected| expected.contains_type_var() || matches!(expected.as_ref(), CalcitTypeAnnotation::Dynamic))
    {
      let staged = args
        .iter()
        .enumerate()
        .map(|(idx, original)| processed_args[idx].clone().unwrap_or_else(|| original.clone()))
        .collect::<Vec<_>>();
      type_checking::specialize_core_expected_types(&info, &CalcitList::from(staged.as_slice()), scope_types, &info.arg_types)
        .and_then(|specialized| specialized.get(arg_idx).cloned())
        .filter(|expected| !expected.contains_type_var() && !matches!(expected.as_ref(), CalcitTypeAnnotation::Dynamic))
    } else {
      None
    };
    // What the call's own expected type says about this argument: the
    // callee's result pattern is matched against it, and the variables it
    // fixes fill this parameter. The reading is contextual only; the
    // argument still has to prove the variables on its own (#2733).
    let offered_bindings = if has_spread {
      None
    } else {
      let pattern = refreshed_checked_contract
        .as_ref()
        .or(checked_contract.as_ref())
        .map(|contract| &contract.return_type)
        .or_else(|| refreshed_case.as_ref().map(|(case, _)| &case.return_type))
        .unwrap_or(&info.return_type);
      let pattern = resolve_namespace_type_refs_for_body(
        pattern.substitute_type_vars_with_where_bounds(&preprocessing_type_bindings, &info.where_bounds),
        &info.def_ns,
      );
      contextual_offered_result_bindings(offered_result.as_ref(), &pattern)
    };
    let offered_slot = offered_value_slot(offered_bindings.as_ref(), expected_type.as_ref());
    let offered_fn_inputs = offered_callback_inputs(offered_bindings.as_ref(), expected_type.as_ref());
    let offered_return = offered_callback_return(offered_bindings.as_ref(), expected_type.as_ref());
    let receiver_fixed = receiver_fixed.or_else(|| offered_slot.clone().filter(|_| !matches!(a, Calcit::Tag(_))));
    // A bare tag at a definite enum parameter names its zero-payload variant (#2701).
    // A generic or untyped core parameter counts once the receiver fixes it, as
    // `assoc` on a struct fixes the value to the field type (#2722).
    let tag_expected = if !matches!(a, Calcit::Tag(_)) {
      None
    } else if let Some(expected) = expected_type
      .as_ref()
      .map(|expected| match expected.as_ref() {
        CalcitTypeAnnotation::Variadic(item) => item.clone(),
        _ => expected.clone(),
      })
      .or_else(|| {
        // Later rest arguments have no slot of their own in the expected list.
        (!has_spread && arg_idx >= info.arg_types.len() && contextual_generic_typing_enabled())
          .then(|| info.rest_type.as_ref())
          .flatten()
          .map(|rest| {
            resolve_namespace_type_refs_for_body(
              rest.substitute_type_vars_with_where_bounds(&preprocessing_type_bindings, &info.where_bounds),
              &info.def_ns,
            )
          })
      })
      && !expected.contains_type_var()
      && !matches!(expected.as_ref(), CalcitTypeAnnotation::Dynamic)
    {
      // Type variables bound by earlier arguments are already substituted,
      // so `(= color :red)` reads the tag as the enum of `color` (#2733).
      Some(expected)
    } else if let Some(slot) = offered_slot {
      Some(slot)
    } else if info.def_ns.as_ref() == calcit::CORE_NS && !has_spread {
      let staged = args
        .iter()
        .enumerate()
        .map(|(idx, original)| processed_args[idx].clone().unwrap_or_else(|| original.clone()))
        .collect::<Vec<_>>();
      type_checking::specialize_core_expected_types(&info, &CalcitList::from(staged.as_slice()), scope_types, &info.arg_types)
        .and_then(|specialized| specialized.get(arg_idx).cloned())
        .filter(|expected| !expected.contains_type_var())
    } else {
      None
    };
    let offered_expected = tag_expected
      .as_ref()
      .or(receiver_fixed.as_ref())
      .or(offered_fn_inputs.as_ref())
      .or(expected_type.as_ref());
    let redundant_hint = if !has_spread
      && let Some(unhinted_a) = strip_source_fn_hint_from_expr(a)
      && (can_refresh_checked_contract || can_refresh_core_types || can_refresh_cases)
    {
      let ind_staged = {
        let contextual_arg = resolve_callback_constructor(&unhinted_a, scope_defs, scope_types, file_ns, check_warnings, call_stack)?;
        let values = args
          .iter()
          .enumerate()
          .map(|(idx, original)| {
            if idx == arg_idx {
              contextual_arg.clone()
            } else if let Some(done) = processed_args[idx].as_ref() {
              done.clone()
            } else {
              original.clone()
            }
          })
          .collect::<Vec<_>>();
        CalcitList::from(values.as_slice())
      };
      let ind_checked_contract = can_refresh_checked_contract
        .then(|| resolve_checked_call_contract(&info.def_ns, &info.name, &ind_staged, scope_types))
        .flatten();
      let ind_core_types = can_refresh_core_types
        .then(|| type_checking::specialize_core_callback_expected_types(info.as_ref(), &ind_staged, scope_types, &info.arg_types))
        .flatten();
      let ind_case = if ind_checked_contract.is_none()
        && ind_core_types.is_none()
        && let Some(schema) = callee_cases_schema.as_ref()
      {
        select_fn_case(schema, &info.def_ns, &ind_staged, scope_types).and_then(|case| {
          let expected = instantiate_fn_case_expected_types(&case, &info.def_ns, &ind_staged, scope_types)?;
          Some((case, expected))
        })
      } else {
        None
      };
      let ind_active_types = ind_checked_contract
        .as_ref()
        .and_then(|contract| contract.expected_types.as_deref())
        .or(ind_core_types.as_deref())
        .or_else(|| ind_case.as_ref().map(|(_, expected)| expected.as_slice()))
        .unwrap_or(&info.arg_types);
      let ind_expected_type = expected_param_type_at(
        ind_active_types,
        contextual_generic_typing_enabled().then_some(info.rest_type.as_ref()).flatten(),
        arg_idx,
      )
      .map(|expected| {
        let expected = if contextual_generic_typing_enabled() {
          expected.substitute_type_vars_with_where_bounds(&preprocessing_type_bindings, &info.where_bounds)
        } else {
          expected
        };
        resolve_namespace_type_refs_for_body(expected, &info.def_ns)
      });
      let mut ind_binders = if let Some((case, _)) = ind_case.as_ref() {
        case.generics.as_ref().clone()
      } else if ind_checked_contract.is_none() {
        info.generics.as_ref().clone()
      } else {
        vec![]
      };
      if let Some(contract) = ind_checked_contract.as_ref() {
        let contract_outputs = crate::calcit::type_annotation::free_type_variable_names(std::slice::from_ref(&contract.return_type));
        for signature in contract
          .expected_types
          .iter()
          .flatten()
          .filter_map(|expected| expected.as_function())
        {
          for binder in crate::calcit::type_annotation::free_type_variable_names(std::slice::from_ref(&signature.return_type)) {
            if crate::calcit::type_annotation::source_type_variable(&binder) == binder.as_ref()
              && contract_outputs.contains(&binder)
              && !ind_binders.contains(&binder)
            {
              ind_binders.push(binder);
            }
          }
        }
      }
      let ind_pattern = ind_checked_contract
        .as_ref()
        .map(|contract| &contract.return_type)
        .or_else(|| ind_case.as_ref().map(|(case, _)| &case.return_type))
        .unwrap_or(&info.return_type);
      let ind_pattern = resolve_namespace_type_refs_for_body(
        ind_pattern.substitute_type_vars_with_where_bounds(&preprocessing_type_bindings, &info.where_bounds),
        &info.def_ns,
      );
      let ind_offered_bindings = contextual_offered_result_bindings(offered_result.as_ref(), &ind_pattern);
      let ind_offered_fn_inputs = offered_callback_inputs(ind_offered_bindings.as_ref(), ind_expected_type.as_ref());
      let ind_offered_return = offered_callback_return(ind_offered_bindings.as_ref(), ind_expected_type.as_ref());
      let ind_offered_expected = ind_offered_fn_inputs.as_ref().or(ind_expected_type.as_ref());
      if ind_offered_expected != offered_expected || ind_binders != callback_output_binders || ind_offered_return != offered_return {
        redundant_hint_context_from_expected(ind_offered_expected, &ind_binders, ind_offered_return)
      } else {
        RedundantHintContext::SameAsExpected
      }
    } else {
      RedundantHintContext::SameAsExpected
    };
    let tag_position = tag_expected
      .as_ref()
      .map(|_| (format!("arg {} of `{}`", arg_idx + 1, info.name).into(), call_location.clone()));
    let result = preprocess_argument_with_offered_return_and_hint_context(
      a,
      offered_expected.map(|annotation| (annotation, member_inputs, callback_output_binders.as_slice())),
      offered_return,
      redundant_hint,
      tag_position,
      scope_defs,
      scope_types,
      file_ns,
      check_warnings,
      call_stack,
    );

    // Always clear the hints after preprocessing, even on error
    HostSinkFrame::set_current_arg_host_nullish(false);

    let form = result?;
    // Same empty-seed widening as the proc and method folds (#2646).
    let is_fold = can_refresh_core_types && arg_idx == 2 && matches!(info.name.as_ref(), "fold" | "foldl" | "reduce");
    let fold_prefix = if is_fold
      && let (Some(receiver), Some(seed)) = (
        processed_args.first().and_then(Option::as_ref),
        processed_args.get(1).and_then(Option::as_ref),
      ) {
      Some(CalcitList::new_inner_from(&[head_form.clone(), receiver.clone(), seed.clone()]))
    } else {
      None
    };
    let form = match fold_prefix
      .as_ref()
      .and_then(|prefix| widened_fold_accumulator(is_fold, prefix, expected_type.as_ref(), &form, scope_types))
    {
      Some(widened) => {
        check_warnings.borrow_mut().truncate(warnings_before);
        let result = redundant_hint::with_suppressed(|| {
          preprocess_argument_with_context(
            a,
            Some((&widened, member_inputs, callback_output_binders.as_slice())),
            scope_defs,
            scope_types,
            file_ns,
            check_warnings,
            call_stack,
          )
        });
        result?
      }
      None => form,
    };
    // Parameters that declare nullability (`JsNullish<T>`) admit an explicit
    // nil join (`if cond val nil`), never an else-less `if`/`when` (`&unit`).
    let nil_policy = if expected_type
      .as_ref()
      .is_some_and(|expected| matches!(expected.as_ref(), CalcitTypeAnnotation::Nullable(_)))
    {
      NilBranchPolicy::AllowNilJoinOnly
    } else {
      NilBranchPolicy::RejectAll
    };
    check_value_position_nil_branch(&form, "call argument", nil_policy, scope_types, file_ns, call_stack, None)?;

    if let Some(expected) = expected_type.as_ref() {
      reject_strict_bare_enum_constructor_value(&form, expected, scope_types, file_ns, def_name, call_stack, call_location.clone())?;
    }

    if contextual_generic_typing_enabled()
      && (!info.generics.is_empty() || checked_contract.is_some() || refreshed_checked_contract.is_some())
      && let Some(binding_expected) = expected_param_type_at(&info.arg_types, info.rest_type.as_ref(), arg_idx)
        .or_else(|| expected_param_type_at(active_expected_types, None, arg_idx))
      && !(matches!(binding_expected.as_ref(), CalcitTypeAnnotation::TypeVar(_))
        && empty_container_has_no_type_evidence(&form, binding_expected.as_ref()))
      && let Some(actual) = resolve_type_value(&form, scope_types)
    {
      // Carry forward non-Never bindings so concrete peers refine an earlier Never slot.
      let mut candidate = preprocessing_type_bindings
        .iter()
        .filter(|(_, ty)| !matches!(ty.as_ref(), CalcitTypeAnnotation::Never))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect::<HashMap<_, _>>();
      let substituted_expected = binding_expected.substitute_type_vars(&candidate);
      let mut proof = scope_types.call_type_proof(
        &info.generics,
        std::slice::from_ref(&substituted_expected),
        std::slice::from_ref(&actual),
      );
      let direct_proof = if proof.prove(actual.as_ref(), substituted_expected.as_ref()).is_proven() {
        for generic in info.generics.iter() {
          if let Some(bound) = proof.result(&CalcitTypeAnnotation::TypeVar(generic.clone())) {
            candidate.insert(generic.clone(), bound);
          }
        }
        true
      } else {
        false
      };
      // Infer the callee's variables from a concrete monomorphic callable,
      // then prove its specialized contract with the normal variance rules.
      // Compatibility alone must never grant input or return evidence.
      let inferred_callable_proof = !direct_proof
        && !actual.contains_type_var()
        && matches!(actual.as_ref(), CalcitTypeAnnotation::Fn(signature) if signature.generics.is_empty())
        && binding_expected
          .resolve_to_fn()
          .is_some_and(|signature| signature.generics.is_empty())
        && actual.compatible_with_bindings(binding_expected.as_ref(), &mut candidate)
        && candidate
          .keys()
          .all(|name| preprocessing_type_bindings.contains_key(name) || info.generics.contains(name))
        && actual
          .prove_with_bindings(binding_expected.substitute_type_vars(&candidate).as_ref(), &mut candidate.clone())
          .is_proven();
      if direct_proof || inferred_callable_proof {
        for (k, v) in &preprocessing_type_bindings {
          if matches!(v.as_ref(), CalcitTypeAnnotation::Never) {
            candidate.entry(k.clone()).or_insert_with(|| v.clone());
          }
        }
        // Keep a proven open binding: dropping it leaves the callee's raw generic
        // names in callback context, where they read as rigid caller variables (#2086).
        preprocessing_type_bindings = candidate;
      }
    }

    processed_args[arg_idx] = Some(form);
  }
  for form in processed_args.into_iter().flatten() {
    ys = ys.push(form);
  }
  let processed_call_args = CalcitList::from(ys.drop_left());
  let is_core_fold_traversal = info.def_ns.as_ref() == calcit::CORE_NS && matches!(info.name.as_ref(), "any?" | "every?" | "each");
  let is_public_predicate = info.def_ns.as_ref() == calcit::CORE_NS && matches!(info.name.as_ref(), "empty?" | "contains?");
  let is_indexed_access = info.def_ns.as_ref() == calcit::CORE_NS && matches!(info.name.as_ref(), "get" | "nth" | "first" | "last");
  let is_core_collection_update =
    info.def_ns.as_ref() == calcit::CORE_NS && matches!(info.name.as_ref(), "assoc" | "update" | "dissoc");
  let expanded_special_args =
    if (is_public_predicate || is_core_fold_traversal || is_indexed_access || is_core_collection_update) && has_spread {
      type_inference::expand_literal_call_arguments(&processed_call_args).ok()
    } else {
      None
    };
  let expanded_predicate_args = if is_public_predicate { expanded_special_args.clone() } else { None };
  let expanded_check_args = if is_public_predicate || is_core_fold_traversal || is_indexed_access || is_core_collection_update {
    expanded_special_args.as_ref()
  } else {
    None
  };
  let mut call_has_type_warnings = false;
  if has_spread {
    if is_core_fold_traversal
      && let Some(expanded) = &expanded_special_args
      && expanded.len() == 2
    {
      reject_strict_unsupported_fold_collection_receiver(
        &head_form,
        &expanded[0],
        scope_types,
        file_ns,
        call_stack,
        call_location.clone(),
      )?;
    }
    reject_known_non_list_spreads(&processed_call_args, scope_types, call_stack, call_location.clone())?;
    let warnings_before_call_check = check_warnings.borrow().len();
    type_checking::check_fn_call_arity(
      &head_form,
      effective_user_call_schema(info.as_ref()).as_ref(),
      &processed_call_args,
      call_info,
      "E_FN_ARG_TYPE_MISMATCH",
      check_warnings,
    );
    reject_strict_unproven_generic_relation(
      &head_form,
      expanded_check_args.unwrap_or(&processed_call_args),
      effective_user_call_schema(info.as_ref()).as_ref(),
      scope_types,
      file_ns,
      call_stack,
      call_location.clone(),
    )?;
    if is_indexed_access && let Some(expanded) = &expanded_special_args {
      try_expand_typed_optional_access_call_at(
        &info.def_ns,
        &info.name,
        expanded,
        scope_types,
        file_ns,
        call_stack,
        call_location.clone(),
      )?;
      if let Some(contract) = resolve_checked_call_contract(&info.def_ns, &info.name, expanded, scope_types)
        && let Some(expected_types) = contract.expected_types.as_deref()
      {
        explicit_open::note_callee_use(&head_form);
        reject_strict_unproven_specialized_contract(&head_form, expanded, expected_types, true, scope_types, file_ns, call_stack)?;
      }
    }
    check_user_fn_arg_types(
      info.as_ref(),
      &head_form,
      expanded_check_args.unwrap_or(&processed_call_args),
      scope_types,
      call_info,
      check_warnings,
    );
    call_has_type_warnings = check_warnings.borrow().len() > warnings_before_call_check;
  }
  reject_pending_async_arguments(&head_form, &processed_call_args, scope_types, call_stack)?;
  if matches!(&head_form, Calcit::Import(_)) {
    note_legacy_fn_migration(info.as_ref(), &processed_call_args, scope_types, call_location.clone(), file_ns);
  }
  if !has_spread {
    let mut current_args = processed_call_args;
    if is_core_fold_traversal && current_args.len() == 2 {
      reject_strict_unsupported_fold_collection_receiver(
        &head_form,
        &current_args[0],
        scope_types,
        file_ns,
        call_stack,
        call_location.clone(),
      )?;
    }
    let checked_contract = resolve_checked_call_contract(&info.def_ns, &info.name, &current_args, scope_types);
    let checked_expected_types = checked_contract.as_ref().and_then(|contract| contract.expected_types.as_deref());
    // Core helpers such as `get` resolve to ordinary functions, so validate
    // their statically known struct fields in this branch as well.
    check_struct_field_access(&head_form, &current_args, scope_types, file_ns, call_stack, check_warnings);
    reject_strict_bare_enum_constructor_comparison(&head_form, &current_args, scope_types, file_ns, def_name, call_stack)?;
    reject_strict_nominal_enum_stringification(&head_form, &current_args, scope_types, file_ns, def_name, call_stack)?;
    union_types::reject_union_value_use(&head_form, &current_args, scope_types, call_stack)?;
    warn_on_nominal_enum_legacy_absence_use_at(
      &head_form,
      &current_args,
      scope_types,
      file_ns,
      def_name,
      preferred_source_call_location(call_location.clone(), call_stack),
      check_warnings,
    );
    warn_on_option_erased_to_nil(&head_form, &current_args, scope_types, file_ns, call_stack);
    reject_or_warn_on_js_nullish_predicate_mismatch(
      &head_form,
      &current_args,
      scope_types,
      file_ns,
      def_name,
      check_warnings,
      call_stack,
    )?;
    let mut any_rewritten = false;
    // Rewrite hashmap literal args to struct literals when the expected type is a struct
    if let Some(rewritten) = try_rewrite_map_args_to_structs(
      info.as_ref(),
      checked_expected_types,
      &current_args,
      scope_types,
      file_ns,
      def_name,
      check_warnings,
    ) {
      current_args = rewritten;
      any_rewritten = true;
    }
    // Rewrite loose struct literal args (`?{}`) to struct literals when the expected type is a struct
    if let Some(rewritten) = try_rewrite_loose_struct_args_to_structs(
      info.as_ref(),
      checked_expected_types,
      &current_args,
      scope_types,
      file_ns,
      def_name,
      check_warnings,
    ) {
      current_args = rewritten;
      any_rewritten = true;
    }
    // Rewrite untyped enum literal args to named enums when the expected type is an enum
    if let Some(rewritten) = try_rewrite_enum_args_to_named_enums(
      info.as_ref(),
      checked_expected_types,
      &current_args,
      file_ns,
      def_name,
      check_warnings,
    ) {
      current_args = rewritten;
      any_rewritten = true;
    }
    // Rebuild ys only once after all rewrites
    if any_rewritten {
      let mut new_ys = CalcitList::new_inner_from(std::slice::from_ref(&head_form));
      for (item, original) in current_args.iter().zip(ys.iter().skip(1)) {
        // Contextual lowering happens after argument preprocessing. Validate
        // the manufactured constructor with the same field contract as source
        // constructors, before its nominal type can hide invalid payloads.
        if item != original
          && let Calcit::List(constructor) = item
          && let Some(head) = constructor.first()
        {
          let constructor_args = constructor.drop_left();
          reject_opaque_component_handle_construction(head, &constructor_args, call_stack, call_location.clone())?;
          reject_opaque_js_callable_construction(head, &constructor_args, call_stack, call_location.clone())?;
          reject_opaque_native_async_capability_construction(head, &constructor_args, call_stack, call_location.clone())?;
          if matches!(head, Calcit::Proc(CalcitProc::NativeNamedEnumNew)) {
            reject_strict_unproven_enum_payload(&constructor_args, scope_types, file_ns, call_stack, call_location.clone())?;
            check_enum_construction(&constructor_args, scope_types, file_ns, def_name, check_warnings);
          }
          check_struct_construction_fields(
            head,
            &constructor_args,
            scope_types,
            (file_ns, def_name),
            call_location.clone(),
            call_stack,
            check_warnings,
          )?;
        }
        new_ys = new_ys.push(item.to_owned());
      }
      ys = new_ys;
    }
    // Check indexed access before core/generic `:where` checks so Tuple `nth`
    // (`E_TUPLE_INDEX` / direct `&list:nth` lowering) and unsupported concrete
    // receivers (`E_FN_ARG_TYPE_MISMATCH` / `E_STRUCT_CONTRACT`)
    // retain their dedicated diagnostics and lowering.
    if is_indexed_access
      && let Some(expanded) = try_expand_typed_optional_access_call_at(
        &info.def_ns,
        &info.name,
        &current_args,
        scope_types,
        file_ns,
        call_stack,
        call_location.clone(),
      )?
    {
      let is_tuple_nth = info.name.as_ref() == "nth"
        && current_args
          .first()
          .and_then(|receiver| resolve_type_value(receiver, scope_types))
          .is_some_and(|ty| {
            let ty = CalcitTypeAnnotation::expand_schema_alias(&resolve_bound_type_slot_chain(ty));
            matches!(ty.as_ref(), CalcitTypeAnnotation::Tuple(_))
          });
      if is_tuple_nth {
        explicit_open::note_callee_use(&head_form);
        return preprocess_recorded_lowering(
          post_lowering::RewriteOrigin::TypedAccess,
          || {
            let mut call = vec![head_form.clone()];
            call.extend(current_args.iter().cloned());
            Calcit::from(call)
          },
          &expanded,
          scope_defs,
          scope_types,
          file_ns,
          call_stack,
        );
      }
    }
    check_core_fn_arg_types(
      info.as_ref(),
      &current_args,
      scope_types,
      file_ns,
      def_name,
      call_location.clone(),
      check_warnings,
    );
    let effective_schema = effective_user_call_schema(info.as_ref());
    let effective_schema = if let Some(contract) = checked_contract.as_ref()
      && let Some(expected_types) = contract.expected_types.as_ref()
    {
      // Every gate must check the same receiver-specialized contract. Rebinding
      // a shared output against the original generic schema would narrow it
      // again after the independently inferred callback results were joined.
      let mut signature = effective_schema.as_ref().clone();
      signature.arg_types.clone_from(expected_types);
      signature.return_type = contract.return_type.clone();
      Arc::new(signature)
    } else {
      effective_schema
    };
    reject_strict_dynamic_nominal_argument(
      &head_form,
      &current_args,
      effective_schema.as_ref(),
      scope_types,
      file_ns,
      call_stack,
    )?;
    // Callback specialization must not narrow the receiver's open members.
    // Other core specializations can describe operations with intentional
    // runtime rejection; their input policy is not changed by callback context.
    let core_expected_types =
      type_checking::specialize_core_callback_expected_types(&info, &current_args, scope_types, &info.arg_types)
        .filter(|types| types.iter().any(|annotation| annotation.resolve_to_nonoptional_fn().is_some()));
    if let Some(expected_types) = checked_expected_types.or(core_expected_types.as_deref()) {
      explicit_open::note_callee_use(&head_form);
      reject_strict_unproven_specialized_contract(&head_form, &current_args, expected_types, true, scope_types, file_ns, call_stack)?;
    }
    reject_strict_unproven_generic_relation(
      &head_form,
      &current_args,
      effective_schema.as_ref(),
      scope_types,
      file_ns,
      call_stack,
      call_location.clone(),
    )?;
    let warnings_before_call_check = check_warnings.borrow().len();
    check_user_fn_arg_types(info.as_ref(), &head_form, &current_args, scope_types, call_info, check_warnings);
    call_has_type_warnings = check_warnings.borrow().len() > warnings_before_call_check;
  }
  // Check canonical calls, local aliases, and expandable literal spreads against the indexed access contract.
  if is_indexed_access && !call_has_type_warnings {
    let current_args = if has_spread {
      expanded_special_args.clone()
    } else {
      Some(CalcitList::from(ys.drop_left()))
    };
    if let Some(current_args) = current_args
      && let Some(expanded) = try_expand_typed_optional_access_call_at(
        &info.def_ns,
        &info.name,
        &current_args,
        scope_types,
        file_ns,
        call_stack,
        call_location.clone(),
      )?
    {
      let is_tuple_nth = info.name.as_ref() == "nth"
        && current_args
          .first()
          .and_then(|receiver| resolve_type_value(receiver, scope_types))
          .is_some_and(|ty| {
            let ty = CalcitTypeAnnotation::expand_schema_alias(&resolve_bound_type_slot_chain(ty));
            matches!(ty.as_ref(), CalcitTypeAnnotation::Tuple(_))
          });
      if !has_spread || is_tuple_nth {
        explicit_open::note_callee_use(&head_form);
        return preprocess_recorded_lowering(
          post_lowering::RewriteOrigin::TypedAccess,
          || {
            let mut call = vec![head_form.clone()];
            call.extend(current_args.iter().cloned());
            Calcit::from(call)
          },
          &expanded,
          scope_defs,
          scope_types,
          file_ns,
          call_stack,
        );
      }
    }
  }
  // A spread retains its source evaluation path, even when its literal
  // elements provide all the evidence needed for the call-site checks.
  if !has_spread && let Calcit::Import(CalcitImport { ns, def, .. }) = &head_form {
    let current_args = CalcitList::from(ys.drop_left());
    if ns.as_ref() == calcit::CORE_NS
      && (!bundled_predicate_guards().contains_key(def.as_ref()) || program::has_bundled_core_source())
      && let Some(specialized) = try_specialize_polymorphic_call(ns, def, &current_args, scope_types, file_ns)
    {
      let specialized = check_and_lower_specialized_struct_update(specialized, scope_types, file_ns, call_stack)?;
      if call_has_type_warnings {
        // Keep a rejected call's checked source head, while still running
        // mandatory nominal-write proof before skipping optimization.
        return Ok(Calcit::from(CalcitList::from(ys)));
      }
      return Ok(specialized);
    }
  }
  // Check canonical calls and aliases against the same effective arguments.
  if is_public_predicate && !call_has_type_warnings && (!has_spread || expanded_predicate_args.is_some()) {
    let current_args = expanded_predicate_args.unwrap_or_else(|| CalcitList::from(ys.drop_left()));
    let def = &info.name;
    let requires_bool_return = true;
    if matches!((def.as_ref(), current_args.len()), ("empty?", 1) | ("contains?", 2))
      && let Some(receiver) = current_args.first()
      && let Some(receiver_type) =
        resolve_type_value(receiver, scope_types).map(|ty| CalcitTypeAnnotation::expand_value_type_aliases(&ty))
      && let Some(dispatch) = public_predicate_dispatch(receiver, receiver_type.as_ref(), def, file_ns, scope_types)
      && let Some(selected) = checked_predicate_method(
        &receiver_type,
        &dispatch,
        def,
        &current_args,
        scope_types,
        call_stack,
        call_location.clone(),
      )?
      && !has_spread
      && matches!(&head_form, Calcit::Import(import) if import.ns == info.def_ns && import.def == info.name)
    {
      let expanded = match selected {
        PredicateTarget::Interface => {
          Calcit::from(current_args.push_left(Calcit::Method(def.clone(), calcit::MethodKind::Invoke(receiver_type.clone()))))
        }
        PredicateTarget::Implementation(selected) => {
          let proven = (!requires_bool_return
            || type_inference::infer_type_from_expr(selected.entry, scope_types)
              .and_then(|annotation| annotation.resolve_to_nonoptional_fn())
              .is_some_and(|signature| matches!(signature.return_type.as_ref(), CalcitTypeAnnotation::Bool)))
            && type_inference::fixed_call_arguments_are_proven(selected.entry, &current_args.to_vec());
          if !proven {
            return Ok(Calcit::from(CalcitList::from(ys)));
          }
          let Some(callable) =
            pick_callable_from_method_entry(selected.entry, selected.impl_value, &receiver_type, def, file_ns, call_stack)?
          else {
            return Ok(Calcit::from(CalcitList::from(ys)));
          };
          build_inlined_call(callable, &current_args, scope_types, file_ns)
        }
      };
      return preprocess_recorded_lowering(
        post_lowering::RewriteOrigin::MethodInline,
        || Calcit::from(CalcitList::from(ys)),
        &expanded,
        scope_defs,
        scope_types,
        file_ns,
        call_stack,
      );
    }
  }
  if has_spread {
    ys = ys.prepend(Calcit::Syntax(CalcitSyntax::CallSpread, info.def_ns.to_owned()));
  }
  Ok(Calcit::from(CalcitList::from(ys)))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn check_fn_marked_args(
  defined_args: &[CalcitArgLabel],
  arg_types: &[Arc<CalcitTypeAnnotation>],
  params: &CalcitList,
  file_ns: &str,
  f_name: &str,
  def_name: &str,
  call_location: Option<NodeLocation>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  let param_len = defined_args.iter().filter(|arg| matches!(arg, CalcitArgLabel::Idx(_))).count();
  let has_rest = defined_args.iter().any(|arg| matches!(arg, CalcitArgLabel::RestMark));
  if calcit::accepts_trailing_option_omission(arg_types, param_len, has_rest, params.len()) {
    return;
  }

  let loc = call_location.unwrap_or_else(|| NodeLocation::new(Arc::from(file_ns), Arc::from(def_name), Arc::from(vec![])));
  let mut i = 0;
  let mut j = 0;

  loop {
    let d = defined_args.get(i);
    let r = params.get(j);

    match (d, r) {
      (None, None) => return,
      (_, Some(Calcit::Symbol { sym, .. })) if &**sym == "&" => {
        // dynamic values, can't tell yet
        return;
      }
      (Some(CalcitArgLabel::RestMark), _) => {
        // dynamic args rule, all okay
        return;
      }
      (Some(_), None) => {
        gen_check_warning_with_location_code(
          format!("[Error] lack of args in {f_name} `{defined_args:?}` with `{params}`, at {file_ns}/{def_name}"),
          "E_ARITY",
          loc,
          check_warnings,
        );
        return;
      }
      (None, Some(_)) => {
        gen_check_warning_with_location_code(
          format!("[Error] too many args for {f_name} `{defined_args:?}` with `{params}`, at {file_ns}/{def_name}"),
          "E_ARITY",
          loc,
          check_warnings,
        );
        return;
      }
      (Some(_), Some(_)) => {
        i += 1;
        j += 1;
        continue;
      }
    }
  }
}

/// quick path check function without marks
#[allow(clippy::too_many_arguments)]
pub(super) fn check_fn_args(
  defined_args: &[u16],
  arg_types: &[Arc<CalcitTypeAnnotation>],
  params: &CalcitList,
  file_ns: &str,
  f_name: &str,
  def_name: &str,
  call_location: Option<NodeLocation>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  let expected_size = defined_args.len();
  let actual_size = params.len();
  let loc = call_location.unwrap_or_else(|| NodeLocation::new(Arc::from(file_ns), Arc::from(def_name), Arc::from(vec![])));

  for (idx, item) in params.iter().enumerate() {
    if let Calcit::Syntax(CalcitSyntax::ArgSpread, _) = item {
      if expected_size < (idx + 1) {
        let args = CalcitLocal::display_args(defined_args);
        gen_check_warning_with_location_code(
          format!("[Error] expected {expected_size} args in {f_name} `{args}`, got spreading form `{params}`, at {file_ns}/{def_name}"),
          "E_ARITY",
          loc,
          check_warnings,
        );
      }
      return; // no need to check
    }
  }

  let accepts_omission = calcit::accepts_trailing_option_omission(arg_types, expected_size, false, actual_size);
  if expected_size != actual_size && !accepts_omission {
    gen_check_warning_with_location_code(
      format!("[Error] expected {expected_size} args in {f_name} `{defined_args:?}` with `{params}`, at {file_ns}/{def_name}"),
      "E_ARITY",
      loc,
      check_warnings,
    );
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn check_fn_args_preserves_call_location_instead_of_generated_def() {
    let warnings = RefCell::new(vec![]);
    let loc = NodeLocation::new(Arc::from("app.main"), Arc::from("caller"), Arc::from(vec![3, 1, 2]));
    let params = CalcitList::from(&[Calcit::Number(1.0)][..]);
    check_fn_args(&[1, 2], &[], &params, "app.main", "callee", "caller", Some(loc.clone()), &warnings);
    let list = warnings.borrow();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].location(), &loc);
    assert_eq!(list[0].code(), Some("E_ARITY"));
  }

  #[test]
  fn check_fn_args_falls_back_to_enclosing_def_name_when_coord_absent() {
    let warnings = RefCell::new(vec![]);
    let params = CalcitList::from(&[Calcit::Number(1.0)][..]);
    check_fn_args(&[1, 2], &[], &params, "app.main", "callee", "caller", None, &warnings);
    let list = warnings.borrow();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].location().ns.as_ref(), "app.main");
    assert_eq!(list[0].location().def.as_ref(), "caller");
    assert_ne!(list[0].location().def.as_ref(), GENERATED_DEF);
  }
}
