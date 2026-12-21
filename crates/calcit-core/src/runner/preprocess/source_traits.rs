use std::sync::Weak;

use super::*;

#[derive(Clone)]
pub(super) struct CachedSourceTrait {
  code_weak: Weak<crate::calcit::CalcitList>,
  import_fp: u64,
  result: Option<CalcitTrait>,
}

fn ns_import_map_fingerprint(ns: &str) -> u64 {
  let Ok(prgm) = program::PROGRAM_CODE_DATA.read() else {
    return 0;
  };
  let Some(file) = prgm.get(ns) else {
    return 0;
  };
  let mut fp = file.import_map.len() as u64;
  for rule in file.import_map.values() {
    fp ^= (Arc::as_ptr(rule) as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
  }
  fp
}

fn code_list_arc(code: &Calcit) -> Option<&Arc<crate::calcit::CalcitList>> {
  match code {
    Calcit::List(items) => Some(items),
    Calcit::Thunk(thunk) => code_list_arc(thunk.get_code()),
    _ => None,
  }
}

pub(super) fn resolve_trait_def_from_source_code(code: &Calcit, file_ns: &str) -> Option<CalcitTrait> {
  let (is_deftrait, items) = CalcitTrait::unwrap_source_decl(code)?;
  if is_deftrait {
    parse_deftrait_source(items, file_ns)
  } else {
    parse_trait_new_source(items, file_ns)
  }
}

pub fn lookup_source_backed_trait_def(ns: &str, def: &str) -> Option<CalcitTrait> {
  // A requires cycle is reported by the declaration check; resolution stops
  // at the repeated origin instead of recursing without bound.
  let key = (ns.to_owned(), def.to_owned());
  let is_outer = session::with_session(|s| {
    let active = s.caches.active_source_traits.borrow();
    if active.contains(&key) {
      return None;
    }
    Some(active.is_empty())
  })?;
  let code = program::lookup_def_code(ns, def)?;
  let cache_key = is_outer.then(|| code_list_arc(&code)).flatten();
  if let Some(items) = cache_key {
    let ptr = Arc::as_ptr(items) as usize;
    let import_fp = ns_import_map_fingerprint(ns);
    if let Some(hit) = session::with_session(|s| {
      let cache = s.caches.source_trait_cache.borrow();
      cache.get(&ptr).and_then(|entry| {
        if entry.import_fp == import_fp && entry.code_weak.upgrade().is_some() {
          Some(entry.result.clone())
        } else {
          None
        }
      })
    }) {
      return hit;
    }
  }
  session::with_session(|s| s.caches.active_source_traits.borrow_mut().push(key));
  let resolved = resolve_trait_def_from_source_code(&code, ns);
  session::with_session(|s| {
    s.caches.active_source_traits.borrow_mut().pop();
  });
  if let Some(items) = cache_key {
    // Only cache leaf traits (no `requires` parents) or traits whose parents
    // are immutable; if a trait has `requires`, skip caching so parent edits in
    // isolated tests are always observed immediately.
    let has_requires = resolved.as_ref().is_some_and(|t| !t.requires.is_empty());
    if !has_requires {
      let ptr = Arc::as_ptr(items) as usize;
      let import_fp = ns_import_map_fingerprint(ns);
      session::with_session(|s| {
        let mut cache = s.caches.source_trait_cache.borrow_mut();
        if cache.len() >= 1024 {
          cache.retain(|_, entry| entry.code_weak.strong_count() > 0);
          if cache.len() >= 1024 {
            cache.clear();
          }
        }
        cache.insert(
          ptr,
          CachedSourceTrait {
            code_weak: Arc::downgrade(items),
            import_fp,
            result: resolved.clone(),
          },
        );
      });
    }
  }
  resolved
}

/// Resolve a source-declared trait without running project initialization.
pub fn resolve_source_trait_instance_type(ns: &str, def: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  lookup_source_backed_trait_def(ns, def)
    .map(|trait_def| Arc::new(CalcitTypeAnnotation::trait_bound(Arc::new(trait_def.with_definition_ref(ns, def)))))
}

pub(super) fn parse_trait_name_from_source(form: &Calcit) -> Option<EdnTag> {
  CalcitTrait::parse_source_name(form, false)
}

pub(super) fn parse_trait_method_name_from_source(form: &Calcit) -> Option<EdnTag> {
  CalcitTrait::parse_source_member_name(form, false)
}

pub(super) fn parse_trait_member_kind_from_source(form: &Calcit) -> CalcitTraitMemberKind {
  match form {
    Calcit::Tag(_) => CalcitTraitMemberKind::Field,
    _ => CalcitTraitMemberKind::Method,
  }
}

pub(super) type TraitMemberSpecs = (Vec<EdnTag>, Vec<Arc<CalcitTypeAnnotation>>, Vec<CalcitTraitMemberKind>);

fn qualify_bare_field_type_refs(form: &Calcit, file_ns: &str) -> Calcit {
  fn is_quote_head(head: &Calcit) -> bool {
    match head {
      Calcit::Syntax(CalcitSyntax::Quote, _) => true,
      Calcit::Symbol { sym, .. } => sym.as_ref() == "quote",
      Calcit::Import(CalcitImport { ns, def, .. }) => &**ns == calcit::CORE_NS && &**def == "quote",
      _ => false,
    }
  }
  fn is_callable_schema_head(item: &Calcit) -> bool {
    match item {
      Calcit::Symbol { sym, .. } => matches!(sym.trim_start_matches('\''), "Fn" | "Macro"),
      Calcit::List(list) => {
        list.len() == 2 && list.first().is_some_and(is_quote_head) && list.get(1).is_some_and(is_callable_schema_head)
      }
      _ => false,
    }
  }
  fn is_tuple_head(item: &Calcit) -> bool {
    match item {
      Calcit::Proc(CalcitProc::NativeEnum) => true,
      Calcit::Symbol { sym, .. } => sym.as_ref() == "::",
      Calcit::Import(CalcitImport { ns, def, .. }) => &**ns == calcit::CORE_NS && &**def == "::",
      _ => false,
    }
  }
  fn is_callable_schema_form(list: &CalcitList) -> bool {
    match list.first() {
      Some(head) if is_callable_schema_head(head) => true,
      Some(head) if is_tuple_head(head) => list.get(1).is_some_and(is_callable_schema_head),
      _ => false,
    }
  }
  match form {
    Calcit::Symbol { sym, info, location }
      if !sym.starts_with('\'')
        && !sym.contains('/')
        && !sym.contains("::")
        && !sym.starts_with('*')
        && sym.chars().next().is_some_and(|ch| ch.is_ascii_alphabetic())
        && !CalcitTypeAnnotation::is_builtin_type_symbol_name(sym) =>
    {
      let ns = if info.at_ns.is_empty() { file_ns } else { info.at_ns.as_ref() };
      if let Some((resolved_ns, resolved_def)) = program::resolve_type_name_in_ns(ns, sym.as_ref()) {
        Calcit::Symbol {
          sym: Arc::from(format!("{resolved_ns}/{resolved_def}")),
          info: info.to_owned(),
          location: location.to_owned(),
        }
      } else {
        form.to_owned()
      }
    }
    // Preserve callable schemas before parsing so lexical `:generics` (e.g. `T`)
    // bind as `TypeVar` rather than being rewritten to a same-named definition in
    // `file_ns`; unrelated nominal `TypeRef`s inside the parsed `Fn` are qualified
    // afterwards via `qualify_schema_type_refs_in_ns`.
    Calcit::List(list) if is_callable_schema_form(list) => form.to_owned(),
    Calcit::List(list) => Calcit::from(
      list
        .iter()
        .map(|item| qualify_bare_field_type_refs(item, file_ns))
        .collect::<Vec<_>>(),
    ),
    _ => form.to_owned(),
  }
}

pub(super) fn parse_trait_method_specs_from_source<'a>(
  items: impl Iterator<Item = &'a Calcit>,
  file_ns: &str,
) -> Option<TraitMemberSpecs> {
  let mut methods: Vec<EdnTag> = vec![];
  let mut method_types: Vec<Arc<CalcitTypeAnnotation>> = vec![];
  let mut member_kinds: Vec<CalcitTraitMemberKind> = vec![];

  for item in items {
    let Calcit::List(entry) = item else {
      return None;
    };
    if entry.len() != 2 {
      return None;
    }

    let method_name = parse_trait_method_name_from_source(entry.first()?)?;
    let member_kind = parse_trait_member_kind_from_source(entry.first()?);
    let type_form = crate::builtins::meta::qualify_trait_member_type_form(entry.get(1)?, file_ns);
    let method_type = calcit::with_type_annotation_warning_context(format!("trait:{}", method_name.ref_str()), || {
      if matches!(member_kind, CalcitTraitMemberKind::Method) {
        CalcitTypeAnnotation::parse_type_annotation_form_with_generics(&type_form, &[])
      } else {
        let field_form = qualify_bare_field_type_refs(&type_form, file_ns);
        let parsed = CalcitTypeAnnotation::parse_type_annotation_form(&field_form);
        crate::typed_ir::qualify_schema_type_refs_in_ns(&parsed, file_ns)
      }
    });
    methods.push(method_name);
    method_types.push(method_type);
    member_kinds.push(member_kind);
  }

  Some((methods, method_types, member_kinds))
}

/// Whether a `deftrait` source entry is a `(requires Parent)` clause; the legacy
/// `('requires Parent)` head is still accepted.
pub(super) fn is_trait_requires_entry(item: &Calcit) -> bool {
  let Calcit::List(entry) = item else { return false };
  match entry.first() {
    Some(Calcit::Symbol { sym, .. }) => sym.as_ref() == "requires",
    Some(Calcit::List(head)) => {
      head.len() == 2
        && (matches!(head.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
          || matches!(head.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "quote"))
        && matches!(head.get(1), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "requires")
    }
    _ => false,
  }
}

/// Resolve a parent trait reference written in `file_ns` to its definition.
pub(crate) fn resolve_trait_reference_target(form: &Calcit, file_ns: &str) -> Option<(Arc<str>, Arc<str>)> {
  match form {
    Calcit::Import(CalcitImport { ns, def, .. }) => Some((ns.clone(), def.clone())),
    Calcit::Symbol { sym, .. } => {
      let raw_name = sym.as_ref();
      if let Some((ns, name)) = raw_name.rsplit_once('/') {
        let target_ns = program::lookup_ns_target_in_import(file_ns, ns).unwrap_or_else(|| Arc::from(ns));
        Some((target_ns, Arc::from(name)))
      } else if program::has_def_code(file_ns, raw_name) {
        Some((Arc::from(file_ns), sym.clone()))
      } else if let Some(target_ns) = program::lookup_def_target_in_import(file_ns, raw_name) {
        Some((target_ns, sym.clone()))
      } else if program::has_def_code(calcit::CORE_NS, raw_name) {
        Some((Arc::from(calcit::CORE_NS), sym.clone()))
      } else {
        None
      }
    }
    _ => None,
  }
}

/// Source-backed parents of a trait; unresolved references are left to the
/// declaration check, which reports them with `E_INVALID_TRAIT_SCHEMA`.
pub(super) fn resolve_trait_requires_from_source<'a>(
  parents: impl Iterator<Item = &'a Calcit>,
  file_ns: &str,
) -> Vec<Arc<CalcitTrait>> {
  parents
    .filter_map(|parent| {
      let (ns, def) = resolve_trait_reference_target(parent, file_ns)?;
      lookup_source_backed_trait_def(&ns, &def).map(|trait_def| Arc::new(trait_def.with_definition_ref(&ns, &def)))
    })
    .collect()
}

pub(super) fn with_source_requires(mut trait_def: CalcitTrait, requires: Vec<Arc<CalcitTrait>>) -> CalcitTrait {
  trait_def.requires = Arc::new(requires);
  trait_def
}

pub(super) fn is_trait_types_entry(item: &Calcit) -> bool {
  matches!(item, Calcit::List(entry) if matches!(entry.first(), Some(Calcit::Tag(tag)) if tag.ref_str() == "types"))
}

pub(super) fn parse_trait_associated_types_from_source<'a>(
  items: impl Iterator<Item = &'a Calcit>,
) -> Vec<crate::calcit::CalcitAssociatedTypeDecl> {
  let mut out = Vec::new();
  for item in items {
    match item {
      Calcit::Tag(tag) => out.push(crate::calcit::CalcitAssociatedTypeDecl::simple(tag.to_owned())),
      Calcit::Symbol { sym, .. } | Calcit::Str(sym) => out.push(crate::calcit::CalcitAssociatedTypeDecl::simple(EdnTag::new(
        sym.trim_start_matches('\''),
      ))),
      Calcit::List(parts) => {
        let offset = usize::from(
          matches!(parts.first(), Some(Calcit::Proc(CalcitProc::List)))
            || matches!(parts.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "[]")
            || matches!(parts.first(), Some(Calcit::Import(CalcitImport { ns, def, .. })) if &**ns == calcit::CORE_NS && &**def == "[]"),
        );
        let Some(head) = parts.get(offset) else {
          continue;
        };
        let assoc_name = match head {
          Calcit::Tag(tag) => tag.to_owned(),
          Calcit::Symbol { sym, .. } | Calcit::Str(sym) => EdnTag::new(sym.trim_start_matches('\'')),
          _ => continue,
        };
        let mut params = Vec::new();
        for p in parts.iter().skip(offset + 1) {
          match p {
            Calcit::Tag(tag) => params.push(Arc::from(tag.ref_str())),
            Calcit::Symbol { sym, .. } | Calcit::Str(sym) => params.push(Arc::from(sym.trim_start_matches('\''))),
            _ => {}
          }
        }
        out.push(crate::calcit::CalcitAssociatedTypeDecl::generic(assoc_name, params));
      }
      _ => {}
    }
  }
  out
}

pub(super) fn parse_trait_new_source(items: &CalcitList, file_ns: &str) -> Option<CalcitTrait> {
  let name = parse_trait_name_from_source(items.get(1)?)?;
  let Calcit::List(method_specs) = items.get(2)? else { return None };
  let (methods, method_types, member_kinds) = parse_trait_method_specs_from_source(method_specs.iter(), file_ns)?;
  let mut trait_def = CalcitTrait::new_with_member_kinds(name, methods, method_types, Some(member_kinds));
  let requires = match items.get(3) {
    None => vec![],
    Some(Calcit::List(parents)) => resolve_trait_requires_from_source(
      parents.iter().filter(|item| {
        !matches!(item, Calcit::Proc(CalcitProc::List)) && !matches!(item, Calcit::Symbol { sym, .. } if sym.as_ref() == "[]")
      }),
      file_ns,
    ),
    Some(_) => return None,
  };
  if let Some(Calcit::List(assoc_items)) = items.get(4) {
    let assoc_types = parse_trait_associated_types_from_source(assoc_items.iter().filter(|item| {
      !matches!(item, Calcit::Proc(CalcitProc::List)) && !matches!(item, Calcit::Symbol { sym, .. } if sym.as_ref() == "[]")
    }));
    trait_def.associated_types = Arc::new(assoc_types);
  }
  Some(with_source_requires(trait_def, requires))
}

pub(super) fn parse_deftrait_source(items: &CalcitList, file_ns: &str) -> Option<CalcitTrait> {
  let name = parse_trait_name_from_source(items.get(1)?)?;
  let (methods, method_types, member_kinds) = parse_trait_method_specs_from_source(
    items
      .iter()
      .skip(2)
      .filter(|item| !is_trait_requires_entry(item) && !is_trait_types_entry(item)),
    file_ns,
  )?;
  let parents = items
    .iter()
    .skip(2)
    .filter(|item| is_trait_requires_entry(item))
    .filter_map(|item| match item {
      Calcit::List(entry) if entry.len() == 2 => entry.get(1),
      _ => None,
    })
    .collect::<Vec<_>>();
  let mut assoc_types = Vec::new();
  for entry in items.iter().skip(2).filter(|item| is_trait_types_entry(item)) {
    if let Calcit::List(list) = entry {
      assoc_types.extend(parse_trait_associated_types_from_source(list.iter().skip(1)));
    }
  }
  let mut trait_def = CalcitTrait::new_with_member_kinds(name, methods, method_types, Some(member_kinds));
  trait_def.associated_types = Arc::new(assoc_types);
  Some(with_source_requires(
    trait_def,
    resolve_trait_requires_from_source(parents.into_iter(), file_ns),
  ))
}

pub(super) fn resolve_where_bound_type_for_body(
  bound: &crate::calcit::CalcitGenericBound,
  file_ns: &str,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let mut traits = Vec::with_capacity(bound.traits.len());
  for trait_ref in bound.traits.iter() {
    // #2611: a family bound (`AnyEnum`, `AnyStruct`) is its own evidence; it
    // names no trait definition to resolve.
    if !trait_ref.methods.is_empty() || crate::calcit::type_annotation::family_of_bound_trait(trait_ref).is_some() {
      traits.push(trait_ref.clone());
      continue;
    }

    let raw_name = trait_ref.name.ref_str();
    let (trait_ns, trait_name) = if let Some((ns, name)) = raw_name.rsplit_once('/') {
      let target_ns = program::lookup_ns_target_in_import(file_ns, ns).unwrap_or_else(|| Arc::from(ns));
      (target_ns, Arc::from(name))
    } else if program::has_def_code(file_ns, raw_name) {
      (Arc::from(file_ns), Arc::from(raw_name))
    } else if let Some(target_ns) = program::lookup_def_target_in_import(file_ns, raw_name) {
      (target_ns, Arc::from(raw_name))
    } else if program::has_def_code(calcit::CORE_NS, raw_name) {
      (Arc::from(calcit::CORE_NS), Arc::from(raw_name))
    } else {
      return None;
    };

    let resolved = program::lookup_def_code(&trait_ns, &trait_name)
      .and_then(|code| resolve_trait_def_from_source_code(&code, &trait_ns))?
      .with_definition_ref(&trait_ns, &trait_name);
    traits.push(Arc::new(resolved));
  }

  if traits.is_empty() {
    None
  } else {
    Some(Arc::new(CalcitTypeAnnotation::TraitSet(Arc::new(traits))))
  }
}

/// Resolve named types declared in the same lexical scope, such as a `defstruct`
/// bound by an enclosing `let`. Program-level `TypeRef` resolution cannot see
/// those definitions, so retaining the symbolic reference would make otherwise
/// precise function parameters fall back to `Dynamic` inside the body.
pub(super) fn resolve_local_type_refs_for_body(
  annotation: Arc<CalcitTypeAnnotation>,
  scope_types: &ScopeTypes,
) -> Arc<CalcitTypeAnnotation> {
  let annotation = scope_types.resolve_generic_aliases(annotation);
  map_all_type_references(
    annotation,
    &|name, resolved_args| {
      let lookup_name = name.trim_start_matches('\'').trim_start_matches(':');
      // A qualified declaration is not an alias for a same-named local type.
      let local_type = scope_types.type_reference(lookup_name);
      match local_type.map(AsRef::as_ref) {
        Some(CalcitTypeAnnotation::StructDef(struct_def)) | Some(CalcitTypeAnnotation::Struct(struct_def, _)) => {
          Arc::new(CalcitTypeAnnotation::Struct(struct_def.clone(), resolved_args))
        }
        Some(CalcitTypeAnnotation::EnumDef(enum_def)) | Some(CalcitTypeAnnotation::Enum(enum_def, _)) => {
          Arc::new(CalcitTypeAnnotation::Enum(enum_def.clone(), resolved_args))
        }
        Some(CalcitTypeAnnotation::TraitSet(traits)) if resolved_args.is_empty() && traits.len() == 1 => {
          Arc::new(CalcitTypeAnnotation::TraitSet(traits.clone()))
        }
        Some(local_type) if resolved_args.is_empty() => match local_type.as_trait_definition() {
          Some(trait_def) => Arc::new(CalcitTypeAnnotation::trait_bound(Arc::new(trait_def.clone()))),
          None => Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), resolved_args)),
        },
        _ => Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), resolved_args)),
      }
    },
    &|trait_def| trait_def,
    &|trait_def| {
      if trait_def.runtime_id.is_none() && trait_def.methods.is_empty() && trait_def.requires.is_empty() {
        let lookup_name = trait_def.name.ref_str().trim_start_matches('\'').trim_start_matches(':');
        if trait_def.definition_ref.is_none()
          && let Some(local_type) = scope_types.type_reference(lookup_name)
        {
          if let Some(resolved) = local_type.single_trait() {
            return resolved.clone();
          }
          if let Some(resolved) = local_type.as_trait_definition() {
            return Arc::new(resolved.clone());
          }
        }
      }
      trait_def
    },
  )
}

/// Resolve a parsed type form in the active lexical scope, preferring local
/// `StructDef` / `EnumDef` bindings over same-named global definitions.
pub(super) fn resolve_type_form_in_scope(
  raw_form: &Calcit,
  parsed_form: &Calcit,
  lexical_generics: &[Arc<str>],
  scope_types: &ScopeTypes,
) -> Arc<CalcitTypeAnnotation> {
  let local_nominal_type = match raw_form {
    Calcit::Symbol { sym, .. } if !sym.starts_with('\'') => {
      scope_types.type_reference(sym).and_then(|type_info| match type_info.as_ref() {
        CalcitTypeAnnotation::StructDef(struct_def) | CalcitTypeAnnotation::Struct(struct_def, _) => {
          Some(Arc::new(CalcitTypeAnnotation::struct_type(struct_def.clone())))
        }
        CalcitTypeAnnotation::EnumDef(enum_def) | CalcitTypeAnnotation::Enum(enum_def, _) => {
          Some(Arc::new(CalcitTypeAnnotation::enum_type(enum_def.clone())))
        }
        _ => None,
      })
    }
    _ => None,
  };
  let parsed =
    local_nominal_type.unwrap_or_else(|| CalcitTypeAnnotation::parse_type_annotation_form_with_generics(parsed_form, lexical_generics));
  resolve_local_type_refs_for_body(parsed, scope_types)
}

/// Resolve a qualified source-backed trait reference when an expression-level
/// type assertion carries it outside a function schema. Structs and enums have
/// global `TypeRef` resolvers; traits need the same source lookup so JS
/// external-object lowering does not fall back to dynamic method dispatch.
pub(super) fn resolve_program_trait_refs_for_body(annotation: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  let resolve_trait = |name: &str| {
    let normalized = name.trim_start_matches('\'').trim_start_matches(':');
    let (ns, def) = normalized.rsplit_once('/')?;
    lookup_source_backed_trait_def(ns, def).map(|trait_def| Arc::new(trait_def.with_definition_ref(ns, def)))
  };
  map_all_type_references(
    annotation,
    &|name, resolved_args| {
      if !resolved_args.is_empty() {
        return Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), resolved_args));
      }
      resolve_trait(name)
        .map(|trait_def| Arc::new(CalcitTypeAnnotation::trait_bound(trait_def)))
        .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), resolved_args)))
    },
    &|trait_def| trait_def,
    &|trait_def| {
      if trait_def.runtime_id.is_none() && trait_def.methods.is_empty() && trait_def.requires.is_empty() {
        let target = trait_def.definition_ref.as_deref().unwrap_or_else(|| trait_def.name.ref_str());
        if let Some(resolved) = resolve_trait(target) {
          return resolved;
        }
      }
      trait_def
    },
  )
}

/// A descriptor alias retains its declaring trait's method contract.
pub(super) fn resolve_trait_method_type(trait_def: &CalcitTrait, annotation: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  let qualified = resolve_namespace_type_refs_for_body(annotation, trait_def.declaring_ns().unwrap_or(calcit::CORE_NS));
  resolve_program_trait_refs_for_body(qualified)
}

pub(super) fn unwrap_named_body_parameter_type(
  annotation: Arc<CalcitTypeAnnotation>,
  parameter: Option<&Arc<str>>,
) -> Arc<CalcitTypeAnnotation> {
  let Some(parameter) = parameter else {
    return annotation;
  };
  match annotation.as_ref() {
    CalcitTypeAnnotation::TypeRef(label, args)
      if args.len() == 1 && label.rsplit('/').next().is_some_and(|name| name == parameter.as_ref()) =>
    {
      args.first().expect("checked one named parameter type").clone()
    }
    _ => annotation,
  }
}

pub(super) fn lookup_trait_ns_def_for_preprocess(
  raw_ns: &str,
  raw_def: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Option<Arc<CalcitTrait>>, CalcitErr> {
  ensure_ns_def_compiled(raw_ns, raw_def, check_warnings, call_stack)?;
  Ok(
    program::lookup_compiled_def(raw_ns, raw_def)
      .and_then(|compiled| compiled.source_code)
      .and_then(|code| resolve_trait_def_from_source_code(&code, raw_ns))
      .map(|trait_def| trait_def.with_definition_ref(raw_ns, raw_def))
      .map(Arc::new),
  )
}
