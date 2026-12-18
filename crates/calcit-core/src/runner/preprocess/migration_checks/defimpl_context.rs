use crate::runner::preprocess::*;

const LEGACY_DEFIMPL_NAME_ERROR: &str = "E_LEGACY_SYNTAX";

/// `defimpl T Trait …` names the struct or enum it implements: a local bound to
/// a struct/enum definition, or a top-level one. The retired
/// `defimpl ImplName Trait …` named the implementation instead.
pub(in crate::runner::preprocess) fn reject_legacy_defimpl_name(
  args: &CalcitList,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
  call_location: Option<crate::calcit::NodeLocation>,
) -> Result<(), CalcitErr> {
  let Some(Calcit::Symbol { sym: name, .. }) = args.first() else {
    return Ok(());
  };
  let names_type = if scope_defs.contains(name) {
    match scope_types.get(name).map(AsRef::as_ref) {
      Some(CalcitTypeAnnotation::StructDef(_) | CalcitTypeAnnotation::EnumDef(_)) => true,
      // A local without a known type still names a value written in scope,
      // never the implementation being defined.
      Some(annotation) => matches!(annotation, CalcitTypeAnnotation::Dynamic),
      // `Impl $ defimpl Impl Trait …` sees its own binding before it has a type.
      None => false,
    }
  } else {
    program::names_nominal_type_definition(file_ns, name)
  };
  if names_type {
    return Ok(());
  }
  let trait_name = match args.get(1) {
    Some(Calcit::Symbol { sym, .. }) => sym.to_string(),
    _ => String::from("Trait"),
  };
  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Syntax,
    format!(
      "`defimpl {name} {trait_name} …` names the struct or enum it implements, and `{name}` is not one. The form `defimpl ImplName Trait` is retired: write `defimpl T {trait_name} …` with the type `T`, and at the top level list the trait on the type with `(:impls {trait_name})`"
    ),
    LEGACY_DEFIMPL_NAME_ERROR,
    call_stack,
    call_location,
  ))
}

pub(in crate::runner::preprocess) struct DefimplMethodContext {
  pub(in crate::runner::preprocess) methods: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
}

thread_local! {
  pub(in crate::runner::preprocess) static DEFIMPL_METHOD_CONTEXT: RefCell<Option<Arc<DefimplMethodContext>>> = const { RefCell::new(None) };
}

pub(in crate::runner::preprocess) struct DefimplContextScope {
  previous: Option<Arc<DefimplMethodContext>>,
}

impl DefimplContextScope {
  pub(in crate::runner::preprocess) fn enter(context: Option<Arc<DefimplMethodContext>>) -> Self {
    Self {
      previous: DEFIMPL_METHOD_CONTEXT.with(|cell| cell.replace(context)),
    }
  }
}

impl Drop for DefimplContextScope {
  fn drop(&mut self) {
    DEFIMPL_METHOD_CONTEXT.with(|cell| *cell.borrow_mut() = self.previous.take());
  }
}

struct DefimplSelfTarget {
  self_type: Arc<CalcitTypeAnnotation>,
  generics: Vec<Arc<str>>,
  where_bounds: Vec<crate::calcit::CalcitGenericBound>,
}

fn qualify_generic_bounds(
  bounds: &[crate::calcit::CalcitGenericBound],
  target_ns: &Arc<str>,
) -> Vec<crate::calcit::CalcitGenericBound> {
  bounds
    .iter()
    .map(|bound| {
      let traits = bound
        .traits
        .iter()
        .map(|trait_ref| {
          if trait_ref.definition_ref.is_some()
            || !trait_ref.methods.is_empty()
            || crate::calcit::type_annotation::family_of_bound_trait(trait_ref).is_some()
          {
            return trait_ref.clone();
          }
          let raw_name = trait_ref.name.ref_str();
          let (trait_ns, trait_name) = if let Some((ns, name)) = raw_name.rsplit_once('/') {
            let resolved_ns = program::lookup_ns_target_in_import(target_ns, ns).unwrap_or_else(|| Arc::from(ns));
            (resolved_ns, Arc::from(name))
          } else if program::has_def_code(target_ns, raw_name) {
            (target_ns.clone(), Arc::from(raw_name))
          } else if let Some(imported_ns) = program::lookup_def_target_in_import(target_ns, raw_name) {
            (imported_ns, Arc::from(raw_name))
          } else if program::has_def_code(calcit::CORE_NS, raw_name) {
            (Arc::from(calcit::CORE_NS), Arc::from(raw_name))
          } else {
            return trait_ref.clone();
          };
          lookup_source_backed_trait_def(&trait_ns, &trait_name)
            .map(|resolved| Arc::new(resolved.with_definition_ref(&trait_ns, &trait_name)))
            .unwrap_or_else(|| Arc::new(CalcitTrait::new_reference(&format!("{trait_ns}/{trait_name}"))))
        })
        .collect();
      crate::calcit::CalcitGenericBound {
        name: bound.name.clone(),
        traits: Arc::new(traits),
      }
    })
    .collect()
}

fn resolve_defimpl_self_type(
  type_expr: &Calcit,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &ScopeTypes,
  file_ns: &str,
) -> Option<DefimplSelfTarget> {
  let generic_vars = |generics: &[Arc<str>]| -> Arc<Vec<Arc<CalcitTypeAnnotation>>> {
    Arc::new(
      generics
        .iter()
        .map(|g| Arc::new(CalcitTypeAnnotation::TypeVar(g.clone())))
        .collect(),
    )
  };
  if let Calcit::Symbol { sym, .. } = type_expr
    && scope_defs.contains(sym)
  {
    return match scope_types.get(sym).map(AsRef::as_ref) {
      Some(CalcitTypeAnnotation::StructDef(sd)) => Some(DefimplSelfTarget {
        self_type: Arc::new(CalcitTypeAnnotation::Struct(sd.clone(), generic_vars(&sd.generics))),
        generics: sd.generics.as_ref().clone(),
        where_bounds: sd.where_bounds.as_ref().clone(),
      }),
      Some(CalcitTypeAnnotation::EnumDef(ed)) => Some(DefimplSelfTarget {
        self_type: Arc::new(CalcitTypeAnnotation::Enum(ed.clone(), generic_vars(ed.generics()))),
        generics: ed.generics().to_vec(),
        where_bounds: ed.where_bounds().to_vec(),
      }),
      _ => None,
    };
  }
  let (target_ns, target_def) = match type_expr {
    Calcit::Import(import) => (import.ns.clone(), import.def.clone()),
    Calcit::Symbol { sym, .. } => program::resolve_type_name_in_ns(file_ns, sym)?,
    _ => return None,
  };
  let ref_name: Arc<str> = Arc::from(format!("{target_ns}/{target_def}"));
  let make_target = |generics: &[Arc<str>], where_bounds: &[crate::calcit::CalcitGenericBound]| DefimplSelfTarget {
    self_type: Arc::new(CalcitTypeAnnotation::TypeRef(ref_name.clone(), generic_vars(generics))),
    generics: generics.to_vec(),
    where_bounds: qualify_generic_bounds(where_bounds, &target_ns),
  };
  let base_ref = CalcitTypeAnnotation::TypeRef(ref_name.clone(), Arc::new(vec![]));
  if let Some(sd) = base_ref.resolve_to_struct() {
    return Some(make_target(&sd.generics, &sd.where_bounds));
  }
  if let Some(ed) = base_ref.resolve_to_enum() {
    return Some(make_target(ed.generics(), ed.where_bounds()));
  }
  match resolve_program_value_for_preprocess(&target_ns, &target_def, None) {
    Some(Calcit::StructDef(sd)) => Some(make_target(&sd.generics, &sd.where_bounds)),
    Some(Calcit::EnumDef(ed)) => Some(make_target(ed.generics(), ed.where_bounds())),
    _ if program::names_nominal_type_definition(&target_ns, &target_def) => Some(DefimplSelfTarget {
      self_type: Arc::new(CalcitTypeAnnotation::TypeRef(ref_name, Arc::new(vec![]))),
      generics: vec![],
      where_bounds: vec![],
    }),
    _ => None,
  }
}

fn assoc_type_ident(node: &Calcit) -> Option<&str> {
  match node {
    Calcit::Symbol { sym, .. } | Calcit::Str(sym) => Some(sym.trim_start_matches('\'')),
    Calcit::Tag(tag) => Some(tag.ref_str()),
    _ => None,
  }
}

fn parse_defimpl_assoc_bindings(
  args: &CalcitList,
  impl_generics: &[Arc<str>],
  file_ns: &str,
) -> Vec<crate::calcit::CalcitAssociatedTypeBinding> {
  let mut assoc_bindings = Vec::new();
  for clause in args.iter().skip(2) {
    let Calcit::List(list) = clause else { continue };
    if !matches!(list.first(), Some(Calcit::Tag(tag)) if tag.ref_str() == "types") {
      continue;
    }
    for binding in list.iter().skip(1) {
      let Calcit::List(pair) = binding else { continue };
      let (Some(raw_name), Some(raw_type)) = (pair.first(), pair.get(1)) else {
        continue;
      };
      let (assoc_name, assoc_params) = match raw_name {
        Calcit::List(header) if header.len() >= 2 => {
          let Some(head_name) = header.first().and_then(assoc_type_ident).map(EdnTag::new) else {
            continue;
          };
          let Some(params) = header
            .iter()
            .skip(1)
            .map(|p| assoc_type_ident(p).map(Arc::<str>::from))
            .collect::<Option<Vec<_>>>()
          else {
            continue;
          };
          (head_name, params)
        }
        other => match assoc_type_ident(other) {
          Some(name) => (EdnTag::new(name), vec![]),
          None => continue,
        },
      };
      let mut combined_generics = impl_generics.to_vec();
      combined_generics.extend(assoc_params.iter().cloned());
      let qualified_type_form = crate::builtins::meta::qualify_trait_member_type_form(raw_type, file_ns);
      let assoc_ty = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(&qualified_type_form, &combined_generics);
      assoc_bindings.push(crate::calcit::CalcitAssociatedTypeBinding::generic(
        assoc_name,
        assoc_params,
        assoc_ty,
      ));
    }
  }
  assoc_bindings
}

pub(in crate::runner::preprocess) fn resolve_defimpl_method_context(
  args: &CalcitList,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &ScopeTypes,
  file_ns: &str,
) -> Option<Arc<DefimplMethodContext>> {
  let DefimplSelfTarget {
    self_type: implementing_type,
    generics: impl_generics,
    where_bounds: impl_where_bounds,
  } = resolve_defimpl_self_type(args.first()?, scope_defs, scope_types, file_ns)?;
  let trait_expr = args.get(1)?;
  let trait_def = if let Calcit::Symbol { sym, .. } = trait_expr
    && scope_defs.contains(sym)
  {
    scope_types.get(sym).and_then(|t| t.as_trait_definition()).cloned().map(Arc::new)
  } else {
    let (trait_ns, trait_def_name) = resolve_trait_reference_target(trait_expr, file_ns)?;
    lookup_source_backed_trait_def(&trait_ns, &trait_def_name).map(|t| Arc::new(t.with_definition_ref(&trait_ns, &trait_def_name)))
  }?;

  let assoc_bindings = parse_defimpl_assoc_bindings(args, &impl_generics, file_ns);

  let mut bindings = HashMap::new();
  bindings.insert(Arc::from("Self"), implementing_type);
  let mut methods = HashMap::new();
  for (idx, method_tag) in trait_def.methods.iter().enumerate() {
    let Some(method_type) = trait_def.method_types.get(idx) else {
      continue;
    };
    let qualified = resolve_trait_method_type(&trait_def, method_type.clone());
    let method_sig_generics: Vec<Arc<str>> = match qualified.as_ref() {
      CalcitTypeAnnotation::Fn(sig) => sig.generics.as_ref().clone(),
      _ => vec![],
    };
    let mut method_renames: HashMap<Arc<str>, Arc<str>> = HashMap::new();
    let mut method_rename_types: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
    let mut occupied: HashSet<Arc<str>> = impl_generics.iter().cloned().chain(method_sig_generics.iter().cloned()).collect();
    for g in &method_sig_generics {
      if g.as_ref() != "Self" && impl_generics.contains(g) {
        let mut idx_suffix = 0usize;
        let fresh: Arc<str> = loop {
          let candidate: Arc<str> = if idx_suffix == 0 {
            Arc::from(format!("{g}#method"))
          } else {
            Arc::from(format!("{g}#method_{idx_suffix}"))
          };
          idx_suffix += 1;
          if occupied.insert(candidate.clone()) {
            break candidate;
          }
        };
        method_renames.insert(g.clone(), fresh.clone());
        method_rename_types.insert(g.clone(), Arc::new(CalcitTypeAnnotation::TypeVar(fresh)));
      }
    }
    let renamed_qualified = if method_rename_types.is_empty() {
      qualified
    } else {
      qualified.substitute_type_vars(&method_rename_types)
    };
    let with_assoc = crate::builtins::structs::substitute_self_assoc_types(&renamed_qualified, &assoc_bindings);
    let substituted = with_assoc.substitute_type_vars(&bindings);
    let final_type = match substituted.as_ref() {
      CalcitTypeAnnotation::Fn(sig)
        if sig.generics.iter().any(|g| g.as_ref() == "Self") || !impl_generics.is_empty() || !impl_where_bounds.is_empty() =>
      {
        let mut updated = sig.as_ref().clone();
        let mut merged_generics = Vec::new();
        for g in &impl_generics {
          if g.as_ref() != "Self" && !merged_generics.contains(g) {
            merged_generics.push(g.clone());
          }
        }
        for g in sig.generics.iter() {
          if g.as_ref() != "Self" {
            let renamed = method_renames.get(g).cloned().unwrap_or_else(|| g.clone());
            if !merged_generics.contains(&renamed) {
              merged_generics.push(renamed);
            }
          }
        }
        updated.generics = Arc::new(merged_generics);
        let renamed_sig_bounds: Vec<crate::calcit::CalcitGenericBound> = sig
          .where_bounds
          .iter()
          .map(|b| crate::calcit::CalcitGenericBound {
            name: method_renames.get(&b.name).cloned().unwrap_or_else(|| b.name.clone()),
            traits: b.traits.clone(),
          })
          .collect();
        if !impl_where_bounds.is_empty() || !method_renames.is_empty() {
          let mut merged_bounds = impl_where_bounds.clone();
          for b in renamed_sig_bounds {
            if !merged_bounds.contains(&b) {
              merged_bounds.push(b);
            }
          }
          updated.where_bounds = Arc::new(merged_bounds);
        }
        Arc::new(CalcitTypeAnnotation::Fn(Arc::new(updated)))
      }
      _ => substituted,
    };
    methods.insert(Arc::from(method_tag.ref_str()), final_type);
  }
  (!methods.is_empty()).then(|| Arc::new(DefimplMethodContext { methods }))
}

pub(in crate::runner::preprocess) fn reject_legacy_trait_method_tag_syntax(
  macro_info: &crate::calcit::CalcitMacro,
  args: &CalcitList,
  file_ns: &str,
  def_name: &str,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if file_ns == calcit::CORE_NS || macro_info.def_ns.as_ref() != calcit::CORE_NS {
    return Ok(());
  }

  // External-object traits intentionally use `:field` entries for typed
  // property access. Their CodeEntry metadata opts them into this shape.
  let trait_name = if macro_info.name.as_ref() == "deftrait" {
    args.first().and_then(parse_trait_name_from_source).map(|name| name.to_string())
  } else {
    None
  };
  let source_name = trait_name.as_deref().unwrap_or(def_name);

  if macro_name_is_external_object(macro_info, file_ns, source_name) {
    return Ok(());
  }

  let (macro_name, pair_start_idx) = match macro_info.name.as_ref() {
    "deftrait" => ("deftrait", 1),
    "defimpl" => ("defimpl", 2),
    _ => return Ok(()),
  };

  for entry in args.iter().skip(pair_start_idx) {
    let Calcit::List(pair) = entry else {
      continue;
    };

    let Some(Calcit::Tag(method_name)) = pair.first() else {
      continue;
    };
    if method_name.ref_str() == "types" {
      continue;
    }

    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "`{macro_name}` method key `:{method_name}` in {file_ns}/{source_name} is retired; use `.{method_name}` instead (external-object `:field` remains supported)"
      ),
      "E_LEGACY_SYNTAX",
      call_stack,
      entry.get_location(),
    ));
  }
  Ok(())
}

pub(in crate::runner::preprocess) fn macro_name_is_external_object(
  macro_info: &crate::calcit::CalcitMacro,
  file_ns: &str,
  def_name: &str,
) -> bool {
  macro_info.name.as_ref() == "deftrait" && trait_definition_is_external_object(file_ns, def_name)
}

pub(in crate::runner::preprocess) fn trait_definition_is_external_object(file_ns: &str, def_name: &str) -> bool {
  js_ffi::definition_is_external_object(file_ns, def_name)
    || program::lookup_def_code(file_ns, def_name)
      .and_then(|code| resolve_trait_def_from_source_code(&code, file_ns))
      .is_some_and(|trait_def| trait_def.member_kinds.contains(&CalcitTraitMemberKind::Field))
}

pub(in crate::runner::preprocess) fn warn_on_method_name_conflict(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  if file_ns == calcit::CORE_NS {
    return;
  }

  let Calcit::Method(method_name, calcit::MethodKind::Invoke(inferred) | calcit::MethodKind::ExternalInvoke(inferred)) = head else {
    return;
  };

  let Some(receiver) = args.first() else {
    return;
  };

  let Some(type_value) = resolve_type_value(receiver, scope_types)
    .or_else(|| (!matches!(inferred.as_ref(), calcit::CalcitTypeAnnotation::Dynamic)).then(|| inferred.clone()))
  else {
    return;
  };

  let candidates = if let Some(traits) = trait_list_for_receiver(type_value.as_ref(), scope_types) {
    match resolve_trait_method(&traits, method_name.as_ref()) {
      TraitMethodResolution::Ambiguous(candidates) => candidates
        .iter()
        .map(|candidate| candidate.trait_def.origin_label())
        .collect::<Vec<_>>(),
      TraitMethodResolution::Invalid(error) => {
        let message = format!("[Error] method `.{method_name}` cannot use invalid trait metadata in {file_ns}/{def_name}: {error}");
        let loc = head.get_location().or_else(|| receiver.get_location());
        gen_check_warning_code_at(message, "E_INVALID_TRAIT_SCHEMA", file_ns, loc, check_warnings);
        return;
      }
      _ => return,
    }
  } else {
    let Some(impl_values) = get_impls_from_type(type_value.as_ref()) else {
      return;
    };
    match resolve_impl_method(type_value.as_ref(), &impl_values, method_name.as_ref()) {
      ImplMethodResolution::Ambiguous(candidates) => candidates.iter().map(impl_candidate_origin).collect::<Vec<_>>(),
      _ => return,
    }
  };

  let message = format!(
    "[Error] method `.{}` has multiple origin candidates ({}) in {}/{}; ambiguous method dispatch is rejected, use `&trait-call` to disambiguate",
    method_name,
    candidates.join(", "),
    file_ns,
    def_name,
  );

  let loc = head.get_location().or_else(|| receiver.get_location());
  gen_check_warning_code_at(message, "E_AMBIGUOUS_TRAIT_METHOD", file_ns, loc, check_warnings);
}
