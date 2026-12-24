use std::cell::RefCell;
use std::sync::Weak;

use super::*;

type DefStructCacheEntry = (Weak<CalcitList>, Option<Arc<CalcitStructDef>>);
type DefEnumCacheEntry = (Weak<CalcitList>, Option<Arc<CalcitEnumDef>>);
type DefUnionCacheEntry = (Weak<CalcitList>, Option<Arc<CalcitUnionDef>>);

thread_local! {
  static DEFSTRUCT_PARSE_CACHE: RefCell<foldhash::HashMap<usize, DefStructCacheEntry>> = RefCell::new(foldhash::HashMap::default());
  static DEFENUM_PARSE_CACHE: RefCell<foldhash::HashMap<usize, DefEnumCacheEntry>> = RefCell::new(foldhash::HashMap::default());
  static DEFUNION_PARSE_CACHE: RefCell<foldhash::HashMap<usize, DefUnionCacheEntry>> = RefCell::new(foldhash::HashMap::default());
}

fn parse_defstruct_code_cached(items: &Arc<CalcitList>) -> Option<Arc<CalcitStructDef>> {
  let key = Arc::as_ptr(items) as usize;
  if let Some(hit) = DEFSTRUCT_PARSE_CACHE.with(|cache| {
    let cache = cache.borrow();
    cache
      .get(&key)
      .and_then(|(weak, val)| weak.upgrade().is_some().then(|| val.clone()))
  }) {
    return hit;
  }
  let parsed = parse_defstruct_code(items.as_ref()).map(Arc::new);
  DEFSTRUCT_PARSE_CACHE.with(|cache| {
    let mut cache = cache.borrow_mut();
    if cache.len() >= 2048 {
      cache.retain(|_, (weak, _)| weak.strong_count() > 0);
      if cache.len() >= 2048 {
        cache.clear();
      }
    }
    cache.insert(key, (Arc::downgrade(items), parsed.clone()));
  });
  parsed
}

fn parse_defenum_code_cached(items: &Arc<CalcitList>) -> Option<Arc<CalcitEnumDef>> {
  let key = Arc::as_ptr(items) as usize;
  if let Some(hit) = DEFENUM_PARSE_CACHE.with(|cache| {
    let cache = cache.borrow();
    cache
      .get(&key)
      .and_then(|(weak, val)| weak.upgrade().is_some().then(|| val.clone()))
  }) {
    return hit;
  }
  let parsed = parse_defenum_code(items.as_ref()).map(Arc::new);
  DEFENUM_PARSE_CACHE.with(|cache| {
    let mut cache = cache.borrow_mut();
    if cache.len() >= 2048 {
      cache.retain(|_, (weak, _)| weak.strong_count() > 0);
      if cache.len() >= 2048 {
        cache.clear();
      }
    }
    cache.insert(key, (Arc::downgrade(items), parsed.clone()));
  });
  parsed
}

fn parse_defunion_code_cached(items: &Arc<CalcitList>) -> Option<Arc<CalcitUnionDef>> {
  let key = Arc::as_ptr(items) as usize;
  if let Some(hit) = DEFUNION_PARSE_CACHE.with(|cache| {
    let cache = cache.borrow();
    cache
      .get(&key)
      .and_then(|(weak, val)| weak.upgrade().is_some().then(|| val.clone()))
  }) {
    return hit;
  }
  let parsed = parse_defunion_code(items.as_ref()).map(Arc::new);
  DEFUNION_PARSE_CACHE.with(|cache| {
    let mut cache = cache.borrow_mut();
    if cache.len() >= 2048 {
      cache.retain(|_, (weak, _)| weak.strong_count() > 0);
      if cache.len() >= 2048 {
        cache.clear();
      }
    }
    cache.insert(key, (Arc::downgrade(items), parsed.clone()));
  });
  parsed
}

pub(super) fn resolve_struct_annotation(struct_form: &Calcit, class_form: Option<&Calcit>) -> Option<CalcitStructDef> {
  let mut struct_def = resolve_struct_def(struct_form)?;
  if let Some(class_struct) = class_form.and_then(resolve_struct_value) {
    struct_def.impls = vec![Arc::new(CalcitImpl::from_struct(&class_struct))];
  }
  Some(struct_def)
}

pub(super) fn split_nominal_definition_ref(definition_ref: Option<&str>) -> Option<(Arc<str>, Arc<str>)> {
  definition_ref
    .and_then(|path| path.rsplit_once('/'))
    .map(|(namespace, definition)| (Arc::from(namespace), Arc::from(definition)))
}

pub(super) fn resolve_enum_annotation(enum_form: &Calcit, class_form: Option<&Calcit>) -> Option<CalcitEnumDef> {
  let mut enum_def = resolve_enum_def(enum_form)?;
  if let Some(class_struct) = class_form.and_then(resolve_struct_value) {
    enum_def.set_impls(vec![Arc::new(CalcitImpl::from_struct(&class_struct))]);
  }
  Some(enum_def)
}

pub(super) fn resolve_struct_def(form: &Calcit) -> Option<CalcitStructDef> {
  match form {
    Calcit::StructDef(struct_def) => Some(struct_def.as_ref().to_owned()),
    Calcit::Struct(struct_value) => Some(struct_value.struct_ref.as_ref().to_owned()),
    _ => resolve_calcit_value(form).and_then(|value| match value {
      Calcit::StructDef(struct_def) => Some(struct_def.as_ref().to_owned()),
      Calcit::Struct(struct_value) => Some(struct_value.struct_ref.as_ref().to_owned()),
      _ => None,
    }),
  }
}

/// Resolve a struct definition by namespace and definition name from the program registry.
/// Used by `CalcitTypeAnnotation::resolve_to_struct` to look up `TypeRef("ns/def")` at compile time.
pub(super) fn resolve_struct_from_program(ns: &str, def: &str) -> Option<CalcitStructDef> {
  lookup_runtime_ready_registered(ns, def)
    .and_then(|value| match &value {
      Calcit::StructDef(s) => Some(s.as_ref().to_owned()),
      _ => resolve_type_def_from_code(&value).and_then(|resolved| match resolved {
        Calcit::StructDef(s) => Some(s.as_ref().to_owned()),
        _ => None,
      }),
    })
    .or_else(|| {
      lookup_def_code_registered(ns, def).and_then(|code| {
        resolve_type_def_from_code(&code).and_then(|resolved| match resolved {
          Calcit::StructDef(s) => Some(s.as_ref().to_owned()),
          _ => None,
        })
      })
    })
    .map(|struct_def| {
      if struct_def.definition_ref.is_some() {
        struct_def
      } else {
        struct_def.with_definition_ref(ns, def)
      }
    })
}

/// Resolve an enum definition by namespace and definition name from the program registry.
/// Used by `CalcitTypeAnnotation::resolve_to_enum` to look up `TypeRef("ns/def")` at compile time.
pub(super) fn resolve_enum_from_program(ns: &str, def: &str) -> Option<CalcitEnumDef> {
  lookup_runtime_ready_registered(ns, def)
    .and_then(|value| match &value {
      Calcit::EnumDef(e) => Some(e.as_ref().to_owned()),
      Calcit::Struct(struct_value) => CalcitEnumDef::from_struct(struct_value.to_owned()).ok(),
      _ => resolve_type_def_from_code(&value).and_then(|resolved| match resolved {
        Calcit::EnumDef(e) => Some(e.as_ref().to_owned()),
        Calcit::Struct(struct_value) => CalcitEnumDef::from_struct(struct_value).ok(),
        _ => None,
      }),
    })
    .or_else(|| {
      lookup_def_code_registered(ns, def).and_then(|code| {
        resolve_type_def_from_code(&code).and_then(|resolved| match resolved {
          Calcit::EnumDef(e) => Some(e.as_ref().to_owned()),
          Calcit::Struct(struct_value) => CalcitEnumDef::from_struct(struct_value).ok(),
          _ => None,
        })
      })
    })
    .map(|enum_def| {
      if enum_def.definition_ref().is_some() {
        enum_def
      } else {
        enum_def.with_definition_ref(ns, def)
      }
    })
}

pub(super) fn resolve_enum_def(form: &Calcit) -> Option<CalcitEnumDef> {
  match form {
    Calcit::EnumDef(enum_def) => Some(enum_def.as_ref().to_owned()),
    Calcit::Struct(struct_value) => CalcitEnumDef::from_struct(struct_value.to_owned()).ok(),
    _ => resolve_calcit_value(form).and_then(|value| match value {
      Calcit::EnumDef(enum_def) => Some(enum_def.as_ref().to_owned()),
      Calcit::Struct(struct_value) => CalcitEnumDef::from_struct(struct_value).ok(),
      _ => None,
    }),
  }
}

pub(super) fn resolve_struct_value(form: &Calcit) -> Option<CalcitStructValue> {
  match form {
    Calcit::Struct(struct_value) => Some(struct_value.to_owned()),
    _ => resolve_calcit_value(form).and_then(|value| match value {
      Calcit::Struct(struct_value) => Some(struct_value),
      _ => None,
    }),
  }
}

/// Convert a simple [`Calcit`] type-form back to its [`Edn`] representation.
/// Used as a fallback inside [`CalcitTypeAnnotation::to_type_edn`] for `Custom` variants.
pub(super) fn calcit_type_to_edn(form: &Calcit) -> Edn {
  match form {
    Calcit::Nil => Edn::Nil,
    Calcit::Tag(t) => Edn::Tag(t.clone()),
    Calcit::Symbol { sym, .. } => Edn::Symbol(sym.clone()),
    Calcit::List(xs) => Edn::List(EdnListView(xs.iter().map(calcit_type_to_edn).collect())),
    Calcit::Enum(enum_value) => Edn::enum_value(
      match enum_value.tag.as_ref() {
        Calcit::Tag(tag) => tag.ref_str(),
        Calcit::Symbol { sym, .. } => sym.as_ref(),
        _ => return Edn::Nil,
      },
      enum_value.extra.iter().map(calcit_type_to_edn).collect(),
    ),
    _ => Edn::Nil,
  }
}

/// Check whether a definition's source code form resolves to a concrete
/// StructDef or EnumDef. Used to restrict direct `assert-type` type resolution
/// to nominal type definitions, so visible function or value names are never
/// parsed as resolved types.
pub(crate) fn code_resolves_to_nominal_type_def(code: &Calcit) -> bool {
  matches!(
    resolve_type_def_from_code(code),
    Some(Calcit::StructDef(_)) | Some(Calcit::EnumDef(_))
  )
}

/// Whether source code is written as a `defstruct` / `defenum` / `defunion`
/// declaration (possibly behind `quote`, `def` or `impl-traits`), judged from
/// the form heads alone. Unlike [`resolve_type_def_from_code`] it neither
/// parses fields nor follows aliases, so callers can cheaply rule out
/// definitions that can never be a trait.
pub(crate) fn code_declares_data_definition(code: &Calcit) -> bool {
  if let Calcit::Thunk(thunk) = code {
    return code_declares_data_definition(thunk.get_code());
  }
  let Calcit::List(items) = code else {
    return false;
  };
  let Some(head) = items.first() else {
    return false;
  };
  if matches!(head, Calcit::Syntax(CalcitSyntax::Quote, _))
    || matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "quote")
    || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == CORE_NS && &**def == "quote")
  {
    return items.get(1).is_some_and(code_declares_data_definition);
  }
  if is_def_head(head) {
    return items.get(2).is_some_and(code_declares_data_definition);
  }
  if is_impl_traits_head(head) {
    return items.get(1).is_some_and(code_declares_data_definition);
  }
  is_defstruct_head(head)
    || is_struct_new_head(head)
    || is_defenum_head(head)
    || is_enum_new_head(head)
    || is_defunion_head(head)
    || is_union_new_head(head)
}

pub fn resolve_type_def_from_code(code: &Calcit) -> Option<Calcit> {
  // Follow data-definition aliases without evaluating an unfinished impl.
  // The shared lookup guard covers both source symbols and compiled imports.
  if matches!(code, Calcit::Import(_) | Calcit::Symbol { .. }) {
    return resolve_calcit_value(code).filter(|value| matches!(value, Calcit::StructDef(_) | Calcit::EnumDef(_)));
  }
  // Unwrap thunks: defstruct/defenum definitions are stored as unevaluated thunks
  if let Calcit::Thunk(thunk) = code {
    return resolve_type_def_from_code(thunk.get_code());
  }
  let Calcit::List(items) = code else {
    return None;
  };
  if let Some(head) = items.first()
    && (matches!(head, Calcit::Syntax(CalcitSyntax::Quote, _))
      || matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "quote")
      || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == CORE_NS && &**def == "quote"))
    && let Some(inner) = items.get(1)
  {
    return resolve_type_def_from_code(inner);
  }
  let head = items.first()?;
  // Data definitions are often stored behind `def` and `impl-traits` wrappers.
  // Peel those value-preserving forms before looking for defstruct/defenum so
  // named type references retain their concrete runtime representation.
  if is_def_head(head)
    && let Some(value) = items.get(2)
  {
    let resolved = resolve_type_def_from_code(value)?;
    // When `def <DefName> (defstruct|defenum <TypeName> ...)` declares a nominal type
    // directly under a different definition name than its type tag, align the static
    // `definition_ref` with the runtime `with_runtime_definition_ref(ns, DefName)` identity.
    // Aliases (`def Alias Base`) preserve the target's canonical `definition_ref`.
    if code_declares_data_definition(value)
      && let Some(Calcit::Symbol { sym: def_sym, info, .. }) = items.get(1)
    {
      return Some(match resolved {
        Calcit::StructDef(s) => Calcit::StructDef(Arc::new(s.as_ref().clone().with_definition_ref(&info.at_ns, def_sym))),
        Calcit::EnumDef(e) => Calcit::EnumDef(Arc::new(e.as_ref().clone().with_definition_ref(&info.at_ns, def_sym))),
        other => other,
      });
    }
    return Some(resolved);
  }
  if is_impl_traits_head(head)
    && let Some(value) = items.get(1)
  {
    return resolve_type_def_from_code(value);
  }
  if is_defstruct_head(head) || is_struct_new_head(head) {
    return parse_defstruct_code_cached(items).map(Calcit::StructDef);
  }
  if is_defenum_head(head) || is_enum_new_head(head) {
    return parse_defenum_code_cached(items).map(Calcit::EnumDef);
  }
  if is_defunion_head(head) || is_union_new_head(head) {
    return parse_defunion_code_cached(items).map(Calcit::UnionDef);
  }
  None
}

/// A union member as `&union-def:new` stores it at runtime: the macro writes
/// `quote $ List Number`, and evaluating that leaves the bare list
/// `(List Number)`, which reads as a compact type again here. Other forms are
/// returned unchanged.
pub fn declared_type_form(form: &Calcit) -> Calcit {
  if crate::calcit::type_expr::unquoted_compact_form(form).is_some() {
    Calcit::from(vec![Calcit::Syntax(CalcitSyntax::Quote, Arc::from(CORE_NS)), form.to_owned()])
  } else {
    form.to_owned()
  }
}

pub(super) fn is_defunion_head(head: &Calcit) -> bool {
  matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "defunion")
    || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == CORE_NS && &**def == "defunion")
}

pub(super) fn is_union_new_head(head: &Calcit) -> bool {
  matches!(head, Calcit::Proc(CalcitProc::NativeUnionNew))
    || matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "&union-def:new")
    || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == CORE_NS && &**def == "&union-def:new")
}

/// Read a `defunion` source form without evaluating it. Member forms stay as
/// written; `CalcitUnionDef::members` parses them on demand.
pub(super) fn parse_defunion_code(items: &CalcitList) -> Option<CalcitUnionDef> {
  let name_form = items.get(1)?;
  let name = parse_type_name(name_form)?;
  let definition_ref = match name_form {
    Calcit::Symbol { info, .. } => Some(Arc::from(format!("{}/{}", info.at_ns, name.ref_str()))),
    _ => None,
  };
  let members: Vec<Calcit> = items.iter().skip(2).cloned().collect();
  let mut union_def = CalcitUnionDef::new(name, members);
  union_def.set_definition_ref(definition_ref);
  Some(union_def)
}

/// Read a `defunion` from definition source without evaluating anything:
/// only `quote`, thunk and `def` wrappers are peeled.
pub(super) fn union_def_from_code(code: &Calcit) -> Option<CalcitUnionDef> {
  match code {
    Calcit::Thunk(thunk) => union_def_from_code(thunk.get_code()),
    Calcit::List(items) => {
      let head = items.first()?;
      if matches!(head, Calcit::Syntax(CalcitSyntax::Quote, _)) || matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "quote")
      {
        return union_def_from_code(items.get(1)?);
      }
      if is_def_head(head) {
        return union_def_from_code(items.get(2)?);
      }
      if is_defunion_head(head) || is_union_new_head(head) {
        return parse_defunion_code_cached(items).map(|union_def| union_def.as_ref().to_owned());
      }
      None
    }
    Calcit::UnionDef(union_def) => Some(union_def.as_ref().to_owned()),
    _ => None,
  }
}

/// Resolve a union definition by namespace and definition name from the program registry.
pub(super) fn resolve_union_from_program(ns: &str, def: &str) -> Option<Arc<CalcitUnionDef>> {
  let mut union_def = lookup_def_code_registered(ns, def).and_then(|code| union_def_from_code(&code))?;
  union_def.set_definition_ref(Some(Arc::from(format!("{ns}/{def}"))));
  Some(Arc::new(union_def))
}

pub(super) fn is_def_head(head: &Calcit) -> bool {
  matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "def")
    || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == CORE_NS && &**def == "def")
}

pub(super) fn is_impl_traits_head(head: &Calcit) -> bool {
  matches!(
    head,
    Calcit::Proc(CalcitProc::NativeStructImplTraits | CalcitProc::NativeEnumImplTraits)
  )
}

pub(super) fn is_defstruct_head(head: &Calcit) -> bool {
  matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "defstruct")
    || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == CORE_NS && &**def == "defstruct")
}

pub(super) fn is_defenum_head(head: &Calcit) -> bool {
  matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "defenum")
    || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == CORE_NS && &**def == "defenum")
}

pub(super) fn is_struct_new_head(head: &Calcit) -> bool {
  matches!(head, Calcit::Proc(CalcitProc::NativeStructNew))
    || matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "&struct-def:new")
    || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == CORE_NS && &**def == "&struct-def:new")
}

pub(super) fn is_enum_new_head(head: &Calcit) -> bool {
  matches!(head, Calcit::Proc(CalcitProc::NativeEnumNew))
    || matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "&enum-def:new")
    || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == CORE_NS && &**def == "&enum-def:new")
}

pub(super) fn parse_type_name(form: &Calcit) -> Option<EdnTag> {
  match form {
    Calcit::Symbol { sym, .. } | Calcit::Str(sym) => Some(EdnTag::from(sym.as_ref())),
    Calcit::Tag(tag) => Some(tag.to_owned()),
    _ => None,
  }
}

pub(super) fn is_list_literal_head(head: &Calcit) -> bool {
  matches!(head, Calcit::Proc(CalcitProc::List))
    || matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "[]")
    || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == CORE_NS && &**def == "[]")
}

/// Generic arguments are positional: deduplicate without changing declaration order.
pub(crate) fn dedup_generic_names(generics: &mut Vec<Arc<str>>) {
  let mut seen = HashSet::with_capacity(generics.len());
  generics.retain(|name| seen.insert(name.clone()));
}

pub(super) fn is_impls_clause(items: &CalcitList) -> bool {
  matches!(items.first(), Some(Calcit::Tag(tag)) if tag.ref_str() == "impls")
}

pub(super) fn parse_defstruct_code(items: &CalcitList) -> Option<CalcitStructDef> {
  let forms = normalized_data_definition_forms(items);
  let name_form = forms.get(1)?;
  let name = parse_type_name(name_form)?;
  let definition_ref = match name_form {
    Calcit::Symbol { info, .. } => Some(Arc::from(format!("{}/{}", info.at_ns, name.ref_str()))),
    _ => None,
  };
  let (mut generics, where_bounds, start_idx) = parse_data_definition_header(&forms);
  let mut fields: Vec<(EdnTag, Arc<CalcitTypeAnnotation>, Option<Calcit>)> = Vec::new();

  for item in forms.iter().skip(start_idx) {
    let Calcit::List(pair) = item else {
      return None;
    };
    // Source fields are `(:field type default?)`; macro-expanded ones carry a
    // leading `[]` head: `([] :field type default?)`.
    let offset = usize::from(pair.first().is_some_and(is_list_literal_head));
    if offset == 0 && is_impls_clause(pair) {
      continue;
    }
    let (field_name_form, field_type_form, default_form) = match pair.len() - offset {
      2 => (pair.get(offset)?, pair.get(offset + 1)?, None),
      3 => (pair.get(offset)?, pair.get(offset + 1)?, pair.get(offset + 2)),
      _ => return None,
    };
    let field_name = parse_type_name(field_name_form)?;
    let field_type = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(field_type_form, generics.as_slice());
    let default_value = default_form.and_then(crate::calcit::struct_field_default_from_code);
    fields.push((field_name, field_type, default_value));
  }

  let declaration_fields: Vec<EdnTag> = fields.iter().map(|(name, _, _)| name.to_owned()).collect();
  fields.sort_by(|a, b| a.0.ref_str().cmp(b.0.ref_str()));
  for idx in 1..fields.len() {
    if fields[idx - 1].0 == fields[idx].0 {
      return None;
    }
  }

  dedup_generic_names(&mut generics);

  let field_names: Vec<EdnTag> = fields.iter().map(|(name, _, _)| name.to_owned()).collect();
  let field_types: Vec<Arc<CalcitTypeAnnotation>> = fields.iter().map(|(_, t, _)| t.to_owned()).collect();
  let field_defaults: Vec<Option<Calcit>> = if fields.iter().any(|(_, _, d)| d.is_some()) {
    fields.into_iter().map(|(_, _, d)| d).collect()
  } else {
    vec![]
  };

  Some(CalcitStructDef {
    field_defaults: Arc::new(field_defaults),
    definition_ref,
    name,
    fields: Arc::new(field_names),
    declaration_fields: Some(Arc::new(declaration_fields)),
    field_types: Arc::new(field_types),
    generics: Arc::new(generics),
    where_bounds: Arc::new(where_bounds),
    impls: vec![],
  })
}

pub(super) fn parse_defenum_code(items: &CalcitList) -> Option<CalcitEnumDef> {
  let forms = normalized_data_definition_forms(items);
  let name_form = forms.get(1)?;
  let name = parse_type_name(name_form)?;
  let definition_ref = match name_form {
    Calcit::Symbol { info, .. } => Some(Arc::from(format!("{}/{}", info.at_ns, name.ref_str()))),
    _ => None,
  };
  let (mut generics, where_bounds, start_idx) = parse_data_definition_header(&forms);

  let mut variants: Vec<(EdnTag, Calcit)> = Vec::new();
  for item in forms.iter().skip(start_idx) {
    let Calcit::List(variant) = item else {
      return None;
    };
    let offset = usize::from(variant.first().is_some_and(is_list_literal_head));
    if offset == 0 && is_impls_clause(variant) {
      continue;
    }
    let tag_form = variant.get(offset)?;
    let tag = parse_type_name(tag_form)?;
    let payloads: Vec<Calcit> = variant.iter().skip(offset + 1).map(|v| v.to_owned()).collect();
    let payload_value = if payloads.is_empty() {
      Calcit::Nil
    } else {
      Calcit::List(Arc::new(CalcitList::Vector(payloads)))
    };
    variants.push((tag, payload_value));
  }

  let declaration_variants: Vec<EdnTag> = variants.iter().map(|(tag, _)| tag.to_owned()).collect();
  variants.sort_by(|a, b| a.0.ref_str().cmp(b.0.ref_str()));
  for idx in 1..variants.len() {
    if variants[idx - 1].0 == variants[idx].0 {
      return None;
    }
  }

  let fields: Vec<EdnTag> = variants.iter().map(|(tag, _)| tag.to_owned()).collect();
  let values: Vec<Calcit> = variants.iter().map(|(_, value)| value.to_owned()).collect();
  dedup_generic_names(&mut generics);
  let mut struct_ref = CalcitStructDef::from_fields(name, fields);
  struct_ref.declaration_fields = Some(Arc::new(declaration_variants));
  struct_ref.definition_ref = definition_ref;
  struct_ref.generics = Arc::new(generics);
  struct_ref.where_bounds = Arc::new(where_bounds);
  let struct_value = CalcitStructValue::from_values(Arc::new(struct_ref), values);
  CalcitEnumDef::from_struct(struct_value).ok()
}

/// Generic parameters and bounds after the name of `defstruct` / `defenum`:
/// the `(:generics T …)` and `(:where (T Debug) …)` clauses that `Fn` also
/// takes (#2700), or the older positional `([] T …)` and `({} (T Debug) …)`.
/// Returns them with the index of the first field or variant.
pub(super) fn parse_data_definition_header(forms: &[&Calcit]) -> (Vec<Arc<str>>, Vec<CalcitGenericBound>, usize) {
  if let Some(Calcit::List(clause)) = forms.get(2)
    && is_data_definition_clause(clause, "generics")
  {
    let params = Calcit::List(Arc::new(CalcitList::Vector(clause.iter().skip(1).cloned().collect())));
    let generics = CalcitTypeAnnotation::parse_generics_list(&params).unwrap_or_default();
    if let Some(Calcit::List(clause)) = forms.get(3)
      && is_data_definition_clause(clause, "where")
    {
      let bounds = std::iter::once(Calcit::Proc(CalcitProc::NativeMap)).chain(clause.iter().skip(1).cloned());
      let bounds = Calcit::List(Arc::new(CalcitList::Vector(bounds.collect())));
      let where_bounds = CalcitTypeAnnotation::parse_where_bounds_form(&bounds, generics.as_slice(), true);
      return (generics, where_bounds, 4);
    }
    return (generics, vec![], 3);
  }

  let mut generics: Vec<Arc<str>> = vec![];
  let mut where_bounds = vec![];
  let mut start_idx = 2;
  if let Some(generics_form) = forms.get(2)
    && let Some(vars) = CalcitTypeAnnotation::parse_generics_list(generics_form)
  {
    generics = vars;
    start_idx = 3;
  }
  let has_where_form = forms.get(start_idx).is_some_and(|form| match form {
    Calcit::Map(_) => true,
    Calcit::List(xs) => xs.first().is_some_and(CalcitTypeAnnotation::is_schema_map_literal_head),
    _ => false,
  });
  if has_where_form && let Some(form) = forms.get(start_idx) {
    where_bounds = CalcitTypeAnnotation::parse_where_bounds_form(form, generics.as_slice(), true);
    start_idx += 1;
  }
  (generics, where_bounds, start_idx)
}

/// A `(:generics …)` or `(:where …)` clause of a data definition.
pub(super) fn is_data_definition_clause(clause: &CalcitList, name: &str) -> bool {
  matches!(clause.first(), Some(Calcit::Tag(tag)) if tag.ref_str() == name)
}

/// `defstruct` and `defenum` accept a map-headed wrapper (`$ {} ...`) so data
/// definitions can be supplied as one macro argument. Runtime macros normalize
/// that form before parsing generics and `:where`; do the same for static type
/// resolution so a named TypeRef observes identical fields or variants.
pub(super) fn normalized_data_definition_forms(items: &CalcitList) -> Vec<&Calcit> {
  let Some(Calcit::List(wrapper)) = items.get(2) else {
    return items.iter().collect();
  };
  if items.len() != 3 || !wrapper.first().is_some_and(CalcitTypeAnnotation::is_schema_map_literal_head) {
    return items.iter().collect();
  }
  let mut forms = vec![items.first().expect("definition head"), items.get(1).expect("definition name")];
  forms.extend(wrapper.iter().skip(1));
  forms
}

pub(super) fn resolve_calcit_value(form: &Calcit) -> Option<Calcit> {
  if matches!(form, Calcit::Symbol { info, .. } if info.at_ns.is_empty()) {
    return None;
  }
  match form {
    Calcit::Import(_) | Calcit::Symbol { .. } => {
      let (namespace, definition) = match form {
        Calcit::Import(import) => (&import.ns, &import.def),
        Calcit::Symbol { sym, info, .. } => (&info.at_ns, sym),
        _ => unreachable!(),
      };
      // Source aliases may name a fully qualified definition before imports
      // are lowered. Resolve that exact declaration, not a slash-containing
      // name in the alias owner's namespace.
      let qualified = if matches!(form, Calcit::Symbol { .. }) {
        definition
          .rsplit_once('/')
          .map(|(ns, def)| (Arc::<str>::from(ns), Arc::<str>::from(def)))
      } else {
        None
      };
      let (namespace, definition) = qualified.as_ref().map_or((namespace, definition), |(ns, def)| (ns, def));
      let mut short_circuit = false;
      let mut pushed = false;

      IMPORT_RESOLUTION_STACK.with(|stack| {
        let mut stack = stack.borrow_mut();
        if stack.iter().any(|(ns, def)| ns == namespace && def == definition) {
          short_circuit = true;
        } else {
          stack.push((namespace.clone(), definition.clone()));
          pushed = true;
        }
      });

      if short_circuit {
        return None;
      }

      let resolved = lookup_runtime_ready_registered(namespace, definition)
        .map(|value| resolve_type_def_from_code(&value).unwrap_or(value))
        .or_else(|| lookup_def_code_registered(namespace, definition).map(|value| resolve_type_def_from_code(&value).unwrap_or(value)))
        .map(|value| match value {
          Calcit::StructDef(struct_def) if struct_def.definition_ref.is_none() => {
            Calcit::StructDef(Arc::new(struct_def.as_ref().clone().with_definition_ref(namespace, definition)))
          }
          Calcit::EnumDef(enum_def) if enum_def.definition_ref().is_none() => {
            Calcit::EnumDef(Arc::new(enum_def.as_ref().clone().with_definition_ref(namespace, definition)))
          }
          other => other,
        });

      if pushed {
        IMPORT_RESOLUTION_STACK.with(|stack| {
          let mut stack = stack.borrow_mut();
          let _ = stack.pop();
        });
      }

      resolved
    }
    _ => None,
  }
}
