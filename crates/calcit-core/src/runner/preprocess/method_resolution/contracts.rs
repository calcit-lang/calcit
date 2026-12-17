use super::super::*;
use super::dispatch::nominal_impl_tables;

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
  pub(in super::super) fn open(detail: impl Into<String>) -> Self {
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

  pub(in super::super) fn open_with_definition(detail: impl Into<String>, definition: Option<String>) -> Self {
    let mut contract = Self::open(detail);
    contract.definition = definition;
    contract
  }

  pub(in super::super) fn ambiguous(detail: impl Into<String>) -> Self {
    let mut contract = Self::open(detail);
    contract.status = "ambiguous";
    contract
  }
}

pub(in super::super) fn checked_core_method_contract(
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
pub(in super::super) fn refined_impl_method_schema(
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
pub(in super::super) fn with_tuple_receiver_status(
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
  if receiver.is_proven_for(&CalcitTypeAnnotation::trait_bound(trait_def.clone())) {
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
pub(in super::super) fn with_strict_dispatch_status(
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

pub(in super::super) fn scoped_static_method_contract(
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

pub(in super::super) fn static_method_contract_with_impls(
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
    | CalcitTypeAnnotation::Union(_)
    | CalcitTypeAnnotation::TraitDef(_)
    | CalcitTypeAnnotation::ImplDef(_)
    | CalcitTypeAnnotation::OpenFamily(_)
    | CalcitTypeAnnotation::TypeRef(_, _)
    | CalcitTypeAnnotation::TypeSlot(_) => None,
    _ => Some(vec![]),
  }
}

pub(in super::super) enum PredicateDispatch {
  Implementations(Vec<Arc<CalcitImpl>>),
  Interface(Arc<CalcitTrait>),
}

/// Public collection branches precede method dispatch. A nominal receiver's
/// attached methods take precedence over the core fallback, as in invoke_method.
pub(in super::super) fn public_predicate_dispatch(
  value: &Calcit,
  receiver: &CalcitTypeAnnotation,
  name: &str,
  file_ns: &str,
  scope: &ScopeTypes,
) -> Option<PredicateDispatch> {
  use CalcitTypeAnnotation as T;
  if receiver.open_family_name() == Some("AnyStruct")
    || matches!(receiver, T::List(_) | T::Tuple(_) | T::Map(..) | T::Set(_) | T::String)
  {
    return None;
  }
  if let T::Nullable(inner) = receiver {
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
    return super::super::object_safety::resolve_dyn_trait_definition(trait_def, file_ns, Some(scope))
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

pub(in super::super) enum PredicateTarget<'a> {
  Implementation(ImplMethodCandidate<'a>),
  Interface,
}

pub(in super::super) fn checked_predicate_method<'a>(
  receiver: &CalcitTypeAnnotation,
  dispatch: &'a PredicateDispatch,
  name: &str,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  call_stack: &CallStackList,
  location: Option<NodeLocation>,
) -> Result<Option<PredicateTarget<'a>>, CalcitErr> {
  let strict = strict_types_enabled();
  // `empty?` and `contains?` enforce a Bool result.
  let requires_bool_return = true;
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

pub(in super::super) fn public_contains_key_type(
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

pub(in super::super) fn find_method_entry_for_type<'a>(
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
pub(in super::super) fn describe_type(type_value: &CalcitTypeAnnotation) -> String {
  type_value.describe()
}
