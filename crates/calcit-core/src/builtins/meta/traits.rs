use crate::builtins::option_value;
use crate::{
  calcit::{
    self, Calcit, CalcitEnumValue, CalcitErr, CalcitErrKind, CalcitImpl, CalcitImport, CalcitList, CalcitProc, CalcitSymbolInfo,
    CalcitSyntax, CalcitTrait, CalcitTypeAnnotation,
  },
  data::cirru::cirru_to_calcit,
  program,
};

use std::sync::Arc;

use super::type_of;

/// Apply the same method contract restrictions to static declarations and runtime metadata.
fn validate_trait_method_signature(method_type: &CalcitTypeAnnotation, type_form: &Calcit) -> Result<(), CalcitErr> {
  fn contains_dynamic(annotation: &CalcitTypeAnnotation) -> bool {
    use CalcitTypeAnnotation as T;
    match annotation {
      T::Dynamic => true,
      T::List(inner) | T::Set(inner) | T::Ref(inner, _) | T::Variadic(inner) | T::Nullable(inner) => contains_dynamic(inner),
      T::Map(k, v) => contains_dynamic(k) || contains_dynamic(v),
      T::Fn(info) => {
        info.arg_types.iter().any(|t| contains_dynamic(t))
          || info.rest_type.as_ref().is_some_and(|t| contains_dynamic(t))
          || contains_dynamic(info.return_type.as_ref())
      }
      T::Struct(_, args) | T::Enum(_, args) | T::TypeRef(_, args) | T::Tuple(args) => args.iter().any(|t| contains_dynamic(t)),
      _ => false,
    }
  }

  if matches!(method_type, CalcitTypeAnnotation::Dynamic) {
    return Err(CalcitErr::use_str(
      CalcitErrKind::Type,
      format!("&trait::new does not allow Dynamic in method signatures, use :fn (DynFn) if needed: {type_form}"),
    ));
  }
  if !matches!(method_type, CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn) {
    return Err(CalcitErr::use_str(
      CalcitErrKind::Type,
      format!(
        "&trait::new expects method type to be :fn or a typed fn schema like (:: :fn ({{}} (:args ...) (:return ...))), but received: {type_form}"
      ),
    ));
  }
  if matches!(method_type, CalcitTypeAnnotation::Fn(_)) && contains_dynamic(method_type) {
    return Err(CalcitErr::use_str(
      CalcitErrKind::Type,
      format!("&trait::new does not allow Dynamic inside method signatures: {type_form}"),
    ));
  }
  Ok(())
}

/// Qualify quoted short type names in a trait member type that name a
/// definition visible from their namespace (same namespace or `:refer`
/// import). A trait declares no generic binders, so such a name is a nominal
/// reference; leaving it unqualified would parse it as an unbound type
/// variable and lose the field's declared trait. Names that resolve to no
/// definition, builtin types and slots are kept as written, and `Fn`/`Macro`
/// schemas are left to the schema parser because they bind their own
/// `:generics`.
/// Inside a `deftrait` method signature, `Self` is the implicit receiver type
/// parameter: a compact `Fn` schema that mentions `Self` without declaring it
/// gets `Self` added to its `(:generics …)` clause (or a new clause). Other
/// forms are returned unchanged.
pub(crate) fn with_implicit_self_generic(form: &Calcit) -> Calcit {
  fn is_self_symbol(item: &Calcit) -> bool {
    matches!(item, Calcit::Symbol { sym, .. } if sym.trim_start_matches('\'') == "Self")
  }
  fn mentions_self(form: &Calcit) -> bool {
    match form {
      Calcit::List(list) => list.iter().any(mentions_self),
      Calcit::Symbol { sym, .. } => {
        let stripped = sym.trim_start_matches('\'');
        stripped == "Self" || stripped.starts_with("Self::")
      }
      _ => false,
    }
  }
  fn is_quote_head(head: &Calcit) -> bool {
    match head {
      Calcit::Syntax(CalcitSyntax::Quote, _) => true,
      Calcit::Symbol { sym, .. } => sym.as_ref() == "quote",
      Calcit::Import(CalcitImport { ns, def, .. }) => &**ns == calcit::CORE_NS && &**def == "quote",
      _ => false,
    }
  }
  fn is_fn_head(item: &Calcit) -> bool {
    match item {
      Calcit::Symbol { sym, .. } => sym.trim_start_matches('\'') == "Fn",
      Calcit::List(list) => list.len() == 2 && list.first().is_some_and(is_quote_head) && list.get(1).is_some_and(is_fn_head),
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
  fn is_map_head(item: &Calcit) -> bool {
    match item {
      Calcit::Proc(CalcitProc::NativeMap) => true,
      Calcit::Symbol { sym, .. } => sym.as_ref() == "{}",
      Calcit::Import(CalcitImport { ns, def, .. }) => &**ns == calcit::CORE_NS && &**def == "{}",
      _ => false,
    }
  }
  // `Self`, `'Self` or `(quote Self)`.
  fn names_self(item: &Calcit) -> bool {
    match item {
      Calcit::List(list) => list.len() == 2 && list.first().is_some_and(is_quote_head) && list.get(1).is_some_and(is_self_symbol),
      other => is_self_symbol(other),
    }
  }
  fn quoted_self_like(form: &Calcit) -> Option<Calcit> {
    match form {
      Calcit::Symbol { .. } if names_self(form) => Some(form.to_owned()),
      Calcit::List(list) if names_self(form) => Some(Calcit::List(list.to_owned())),
      Calcit::List(list) => list.iter().find_map(quoted_self_like),
      _ => None,
    }
  }
  fn is_list_head(item: &Calcit) -> bool {
    match item {
      Calcit::Proc(CalcitProc::List) => true,
      Calcit::Symbol { sym, .. } => sym.as_ref() == "[]",
      Calcit::Import(CalcitImport { ns, def, .. }) => &**ns == calcit::CORE_NS && &**def == "[]",
      _ => false,
    }
  }
  fn is_schema_generics_entry(item: &Calcit) -> bool {
    matches!(
      item,
      Calcit::List(pair)
        if pair.len() >= 2 && pair.first().is_some_and(|key| CalcitTypeAnnotation::schema_key_matches(key, "generics"))
    )
  }
  fn is_generics_clause(item: &Calcit) -> bool {
    matches!(item, Calcit::List(clause) if matches!(clause.first(), Some(Calcit::Tag(tag)) if tag.ref_str() == "generics"))
  }
  fn self_symbol_like(form: &Calcit) -> Option<Calcit> {
    match form {
      Calcit::Symbol { info, location, .. } => Some(Calcit::Symbol {
        sym: Arc::from("Self"),
        info: info.to_owned(),
        location: location.to_owned(),
      }),
      Calcit::List(list) => list.iter().find_map(self_symbol_like),
      _ => None,
    }
  }
  let Calcit::List(list) = form else {
    return form.to_owned();
  };
  if list.len() == 2 && list.first().is_some_and(is_quote_head) {
    return match list.get(1) {
      Some(inner @ Calcit::List(_)) => Calcit::from(vec![list[0].to_owned(), with_implicit_self_generic(inner)]),
      _ => form.to_owned(),
    };
  }
  if !mentions_self(form) {
    return form.to_owned();
  }
  // Canonical `(:: 'Fn ({} (:args …) (:return …) (:generics ([] 'T))))`.
  if list.len() == 3
    && list.first().is_some_and(is_tuple_head)
    && list.get(1).is_some_and(is_fn_head)
    && let Some(Calcit::List(map)) = list.get(2)
    && map.first().is_some_and(is_map_head)
  {
    let Some(self_item) = quoted_self_like(form) else {
      return form.to_owned();
    };
    let mut entries: Vec<Calcit> = map.iter().cloned().collect();
    let generics_index = entries.iter().position(is_schema_generics_entry);
    match generics_index {
      Some(index) => {
        let Calcit::List(entry) = &entries[index] else { unreachable!() };
        let Some(Calcit::List(names)) = entry.get(1) else {
          return form.to_owned();
        };
        if names.iter().any(names_self) {
          return form.to_owned();
        }
        let mut name_items: Vec<Calcit> = names.iter().cloned().collect();
        let insert_at = usize::from(names.first().is_some_and(is_list_head));
        name_items.insert(insert_at, self_item);
        let mut updated_entry: Vec<Calcit> = entry.iter().cloned().collect();
        updated_entry[1] = Calcit::from(name_items);
        entries[index] = Calcit::from(updated_entry);
      }
      None => {
        let list_head = Calcit::Proc(CalcitProc::List);
        entries.push(Calcit::from(vec![
          Calcit::tag("generics"),
          Calcit::from(vec![list_head, self_item]),
        ]));
      }
    }
    return Calcit::from(vec![list[0].to_owned(), list[1].to_owned(), Calcit::from(entries)]);
  }
  // A schema map without the `:: 'Fn` wrapper, as a `hint-fn` body carries it:
  // `({} (:args …) (:return …) (:generics ([] 'T)))`.
  if list.first().is_some_and(is_map_head) {
    let Some(self_symbol) = self_symbol_like(form) else {
      return form.to_owned();
    };
    let mut entries: Vec<Calcit> = list.iter().cloned().collect();
    match entries.iter().position(is_schema_generics_entry) {
      Some(index) => {
        let Calcit::List(entry) = &entries[index] else { unreachable!() };
        let Some(Calcit::List(names)) = entry.get(1) else {
          return form.to_owned();
        };
        if names.iter().any(names_self) {
          return form.to_owned();
        }
        let mut name_items: Vec<Calcit> = names.iter().cloned().collect();
        let insert_at = usize::from(names.first().is_some_and(is_list_head));
        name_items.insert(insert_at, self_symbol);
        let mut updated_entry: Vec<Calcit> = entry.iter().cloned().collect();
        updated_entry[1] = Calcit::from(name_items);
        entries[index] = Calcit::from(updated_entry);
      }
      None => {
        let list_head = Calcit::Proc(CalcitProc::List);
        entries.push(Calcit::from(vec![
          Calcit::tag("generics"),
          Calcit::from(vec![list_head, self_symbol]),
        ]));
      }
    }
    return Calcit::from(entries);
  }
  if !list.first().is_some_and(is_fn_head) {
    return form.to_owned();
  }
  let Some(self_symbol) = self_symbol_like(form) else {
    return form.to_owned();
  };
  let mut items: Vec<Calcit> = list.iter().cloned().collect();
  if let Some(index) = items.iter().position(is_generics_clause) {
    let Calcit::List(clause) = &items[index] else { unreachable!() };
    if clause.iter().skip(1).any(is_self_symbol) {
      return form.to_owned();
    }
    let mut clause_items: Vec<Calcit> = clause.iter().cloned().collect();
    clause_items.insert(1, self_symbol);
    items[index] = Calcit::from(clause_items);
  } else {
    items.push(Calcit::from(vec![Calcit::tag("generics"), self_symbol]));
  }
  Calcit::from(items)
}

/// Inside a `defimpl Type Trait` method value, a body `hint-fn` describes the
/// implementing type: `Self` is its implicit receiver binder, so the hint
/// schema gets `Self` added to `(:generics …)` exactly as `deftrait` method
/// signatures do. Other forms and hints are returned unchanged.
pub(crate) fn with_implicit_self_generic_in_method_hint(form: &Calcit) -> Calcit {
  fn is_named_head(item: &Calcit, name: &str) -> bool {
    match item {
      Calcit::Symbol { sym, info, .. } => {
        let stripped = sym.trim_start_matches('\'');
        if stripped == name {
          return true;
        }
        let Some((prefix, def)) = stripped.split_once('/') else {
          return false;
        };
        if def != name {
          return false;
        }
        if prefix == calcit::CORE_NS {
          return true;
        }
        if let Some(target_ns) = program::lookup_ns_target_in_import(&info.at_ns, prefix) {
          return target_ns.as_ref() == calcit::CORE_NS;
        }
        prefix == "core" && !program::has_def_code("core", def)
      }
      Calcit::Import(CalcitImport { ns, def, .. }) => &**ns == calcit::CORE_NS && &**def == name,
      _ => false,
    }
  }
  fn is_defn_head(item: &Calcit) -> bool {
    matches!(item, Calcit::Syntax(CalcitSyntax::Defn, _)) || is_named_head(item, "defn")
  }
  fn is_hint_fn_head(item: &Calcit) -> bool {
    matches!(item, Calcit::Syntax(CalcitSyntax::HintFn, _))
      || is_named_head(item, crate::calcit::FN_TYPE_SYNTAX_NAME)
      || is_named_head(item, crate::calcit::LEGACY_HINT_FN_SYNTAX_NAME)
  }
  let Calcit::List(list) = form else {
    return form.to_owned();
  };
  let body_start = if list.first().is_some_and(|head| is_named_head(head, "fn")) {
    2
  } else if list.first().is_some_and(is_defn_head) {
    3
  } else {
    return form.to_owned();
  };
  let mut items: Vec<Calcit> = list.iter().cloned().collect();
  for item in items.iter_mut().skip(body_start) {
    let Calcit::List(hint) = item else {
      continue;
    };
    if hint.len() < 2 || !hint.first().is_some_and(is_hint_fn_head) {
      continue;
    }
    let last = hint.len() - 1;
    let schema = with_implicit_self_generic(hint.get(last).expect("hint-fn has a schema"));
    let mut hint_items: Vec<Calcit> = hint.iter().cloned().collect();
    hint_items[last] = schema;
    *item = Calcit::from(hint_items);
  }
  Calcit::from(items)
}

pub(crate) fn qualify_trait_member_type_form(form: &Calcit, fallback_ns: &str) -> Calcit {
  fn qualify_name(name: &str, info: &CalcitSymbolInfo, fallback_ns: &str) -> Option<String> {
    if name.is_empty()
      || name.contains('/')
      || name.contains("::")
      || name.starts_with('*')
      || !name.chars().next().is_some_and(|ch| ch.is_ascii_alphabetic())
      || CalcitTypeAnnotation::is_builtin_type_symbol_name(name)
    {
      return None;
    }
    let ns = if info.at_ns.is_empty() { fallback_ns } else { info.at_ns.as_ref() };
    if ns.is_empty() {
      return None;
    }
    if program::has_def_code(ns, name) {
      Some(format!("{ns}/{name}"))
    } else {
      program::lookup_def_target_in_import(ns, name)
        .map(|target| format!("{target}/{name}"))
        .or_else(|| program::has_def_code(calcit::CORE_NS, name).then(|| format!("{}/{name}", calcit::CORE_NS)))
    }
  }
  fn is_quote_head(head: &Calcit) -> bool {
    match head {
      Calcit::Syntax(CalcitSyntax::Quote, _) => true,
      Calcit::Symbol { sym, .. } => sym.as_ref() == "quote",
      Calcit::Import(CalcitImport { ns, def, .. }) => &**ns == calcit::CORE_NS && &**def == "quote",
      _ => false,
    }
  }
  // Matches `Fn`, `'Fn` and `(quote Fn)` (likewise `Macro`).
  fn is_callable_schema_head(item: &Calcit) -> bool {
    match item {
      Calcit::Symbol { sym, .. } => matches!(sym.trim_start_matches('\''), "Fn" | "Macro"),
      Calcit::List(list) => {
        list.len() == 2 && list.first().is_some_and(is_quote_head) && list.get(1).is_some_and(is_callable_schema_head)
      }
      _ => false,
    }
  }
  // `::` heads the canonical `(:: 'Fn …)` schema encoding.
  fn is_tuple_head(item: &Calcit) -> bool {
    match item {
      Calcit::Proc(CalcitProc::NativeEnum) => true,
      Calcit::Symbol { sym, .. } => sym.as_ref() == "::",
      Calcit::Import(CalcitImport { ns, def, .. }) => &**ns == calcit::CORE_NS && &**def == "::",
      _ => false,
    }
  }
  // Only the schema head decides: `(Box Fn)` applies `Box` to a `Fn` argument.
  fn is_callable_schema_form(list: &CalcitList) -> bool {
    match list.first() {
      Some(head) if is_callable_schema_head(head) => true,
      Some(head) if is_tuple_head(head) => list.get(1).is_some_and(is_callable_schema_head),
      _ => false,
    }
  }
  fn qualified_symbol_name(sym: &str, info: &CalcitSymbolInfo, fallback_ns: &str) -> Option<Arc<str>> {
    let stripped = sym.trim_start_matches('\'');
    let quotes = &sym[..sym.len() - stripped.len()];
    if quotes.len() > 1 {
      return None;
    }
    qualify_name(stripped, info, fallback_ns).map(|qualified| Arc::from(format!("{quotes}{qualified}")))
  }
  // Inside `quote`, bare symbols are type names too, e.g. `quote $ Box Fn`.
  fn walk(form: &Calcit, fallback_ns: &str, quoted: bool) -> Calcit {
    match form {
      Calcit::Symbol { sym, info, location } if quoted || sym.starts_with('\'') => qualified_symbol_name(sym, info, fallback_ns)
        .map(|qualified| Calcit::Symbol {
          sym: qualified,
          info: info.to_owned(),
          location: location.to_owned(),
        })
        .unwrap_or_else(|| form.to_owned()),
      // Compact `(Fn …)` and canonical `(:: 'Fn …)` schemas, possibly quoted.
      Calcit::List(list) if is_callable_schema_form(list) => form.to_owned(),
      Calcit::List(list) if list.len() == 2 && list.first().is_some_and(is_quote_head) => match list.get(1) {
        Some(inner @ (Calcit::Symbol { .. } | Calcit::List(_))) => {
          Calcit::from(vec![list[0].to_owned(), walk(inner, fallback_ns, true)])
        }
        _ => form.to_owned(),
      },
      Calcit::List(list) => Calcit::from(list.iter().map(|item| walk(item, fallback_ns, quoted)).collect::<Vec<_>>()),
      _ => form.to_owned(),
    }
  }
  walk(&with_implicit_self_generic(form), fallback_ns, false)
}

/// Preserve quoted type syntax while sharing parsing and validation across both phases.
pub(crate) fn parse_trait_method_signature(name: &str, type_form: &Calcit) -> Result<Arc<CalcitTypeAnnotation>, CalcitErr> {
  fn normalize_type_form(form: &Calcit) -> Calcit {
    match form {
      Calcit::List(list) => {
        let mut items: Vec<Calcit> = list.iter().map(normalize_type_form).collect();
        let is_list_literal = matches!(items.first(), Some(Calcit::Proc(CalcitProc::List)))
          || matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "[]");
        if is_list_literal {
          items.remove(0);
        }
        Calcit::List(Arc::new(CalcitList::from(items.as_slice())))
      }
      Calcit::Enum(enum_value) => {
        let tag = enum_value.tag.to_owned();
        let extra = enum_value.extra.to_owned();
        let sum_type = enum_value.sum_type.to_owned();
        Calcit::Enum(CalcitEnumValue { tag, extra, sum_type })
      }
      _ => form.to_owned(),
    }
  }

  let type_form_value = match type_form {
    Calcit::CirruQuote(ys) => cirru_to_calcit(ys),
    _ => type_form.to_owned(),
  };
  let type_form_value = qualify_trait_member_type_form(&normalize_type_form(&type_form_value), "");
  let method_type = calcit::with_type_annotation_warning_context(format!("&trait::new:{name}"), || {
    CalcitTypeAnnotation::parse_type_annotation_form(&type_form_value)
  });
  validate_trait_method_signature(&method_type, &type_form_value)?;
  Ok(method_type)
}

pub fn trait_new(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if !(2..=4).contains(&xs.len()) {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&trait::new expected 2 to 4 arguments, but received:", xs);
  }
  let name = match &xs[0] {
    Calcit::Symbol { sym, .. } => cirru_edn::EdnTag::new(sym.as_ref()),
    Calcit::Tag(tag) => tag.to_owned(),
    other => {
      return CalcitErr::err_str(
        CalcitErrKind::Type,
        format!("&trait::new expects a tag/symbol as name, but received: {other}"),
      );
    }
  };
  let (methods, method_types) = match &xs[1] {
    Calcit::List(list) => {
      let mut items = Vec::with_capacity(list.len());
      let mut types = Vec::with_capacity(list.len());
      for item in list.iter() {
        match item {
          Calcit::List(entry) => {
            if entry.len() != 2 {
              return CalcitErr::err_str(
                CalcitErrKind::Type,
                format!("&trait::new expects (method type) pairs, but received: {item}"),
              );
            }
            let name = match entry.first().unwrap() {
              Calcit::Tag(tag) => tag.to_owned(),
              Calcit::Symbol { sym, .. } => cirru_edn::EdnTag::new(sym.as_ref()),
              other => {
                return CalcitErr::err_str(
                  CalcitErrKind::Type,
                  format!("&trait::new expects method names as tags/symbols, but received: {other}"),
                );
              }
            };
            let method_type = parse_trait_method_signature(name.ref_str(), entry.get(1).unwrap())?;
            items.push(name);
            types.push(method_type);
          }
          Calcit::Tag(_) | Calcit::Symbol { .. } => {
            return CalcitErr::err_str(
              CalcitErrKind::Type,
              format!("&trait::new expects (method type) pairs, but received method name without type: {item}"),
            );
          }
          other => {
            return CalcitErr::err_str(
              CalcitErrKind::Type,
              format!("&trait::new expects (method type) pairs, but received: {other}"),
            );
          }
        }
      }
      (items, types)
    }
    other => {
      return CalcitErr::err_str(
        CalcitErrKind::Type,
        format!("&trait::new expects a list of method specs, but received: {other}"),
      );
    }
  };

  let mut trait_def = CalcitTrait::new_runtime(name, methods, method_types);
  if let Some(assoc_form) = xs.get(3) {
    let assoc_types = trait_associated_types_from_value(assoc_form, &trait_def.name)?;
    trait_def = trait_def.with_associated_types(assoc_types).map_err(|message| {
      let mut error = CalcitErr::use_str(CalcitErrKind::Type, message);
      error.code = Some(String::from("E_INVALID_TRAIT_SCHEMA"));
      error
    })?;
  }
  if let Some(requires_form) = xs.get(2) {
    let requires = trait_requires_from_value(requires_form, &trait_def.name)?;
    trait_def = trait_def.with_requires(requires).map_err(trait_requires_error)?;
  }
  validate_trait_self_assoc_projections(&trait_def)?;
  Ok(Calcit::Trait(Arc::new(trait_def)))
}

fn trait_associated_types_from_value(
  form: &Calcit,
  name: &cirru_edn::EdnTag,
) -> Result<Vec<crate::calcit::CalcitAssociatedTypeDecl>, CalcitErr> {
  let Calcit::List(items) = form else {
    return Err(CalcitErr::use_str(
      CalcitErrKind::Type,
      format!("trait {name} expects its associated types as a list of names, but received: {form}"),
    ));
  };
  items
    .iter()
    .map(|item| match item {
      Calcit::Tag(tag) => Ok(crate::calcit::CalcitAssociatedTypeDecl::simple(tag.to_owned())),
      Calcit::Symbol { sym, .. } => Ok(crate::calcit::CalcitAssociatedTypeDecl::simple(cirru_edn::EdnTag::new(
        sym.trim_start_matches('\''),
      ))),
      Calcit::List(parts) if parts.len() >= 2 => {
        let assoc_name = match parts.first().unwrap() {
          Calcit::Tag(tag) => tag.to_owned(),
          Calcit::Symbol { sym, .. } => cirru_edn::EdnTag::new(sym.trim_start_matches('\'')),
          other => {
            return Err(CalcitErr::use_str(
              CalcitErrKind::Type,
              format!("trait {name}: GAT associated type name must be a tag or symbol, but received: {other}"),
            ));
          }
        };
        let mut params = Vec::with_capacity(parts.len() - 1);
        for part in parts.iter().skip(1) {
          let param = match part {
            Calcit::Tag(tag) => tag.ref_str().to_owned(),
            Calcit::Symbol { sym, .. } => sym.trim_start_matches('\'').to_owned(),
            other => {
              return Err(CalcitErr::use_str(
                CalcitErrKind::Type,
                format!("trait {name}: GAT associated type parameter must be a tag or symbol, but received: {other}"),
              ));
            }
          };
          params.push(Arc::from(param));
        }
        Ok(crate::calcit::CalcitAssociatedTypeDecl::generic(assoc_name, params))
      }
      other => Err(CalcitErr::use_str(
        CalcitErrKind::Type,
        format!("trait {name}: each associated type must be a tag, symbol, or (Name Param...), but received: {other}"),
      )),
    })
    .collect()
}

pub(crate) fn validate_trait_self_assoc_projections(trait_def: &CalcitTrait) -> Result<(), CalcitErr> {
  for (method, method_type) in trait_def.methods.iter().zip(trait_def.method_types.iter()) {
    let mut bad: Option<String> = None;
    method_type.walk_components(&mut |node| {
      if bad.is_some() {
        return false;
      }
      if let CalcitTypeAnnotation::AssocType(base, assoc, args) = node
        && matches!(base.as_ref(), CalcitTypeAnnotation::TypeVar(v) if crate::calcit::type_annotation::source_type_variable(v) == "Self")
      {
        match trait_def.reachable_associated_type_decl(assoc.ref_str()) {
          None => {
            bad = Some(format!(
              "trait {} method `.{}` projects unknown associated type `Self::{}` (declare `(:types {})` on {} or a required parent trait)",
              trait_def.origin_label(),
              method.ref_str(),
              assoc.ref_str(),
              assoc.ref_str(),
              trait_def.origin_label()
            ));
            return false;
          }
          Some(decl) if decl.arity() != args.len() => {
            bad = Some(format!(
              "trait {} method `.{}` projects `Self::{}` with {} type argument(s), but trait declares {} type parameter(s)",
              trait_def.origin_label(),
              method.ref_str(),
              assoc.ref_str(),
              args.len(),
              decl.arity()
            ));
            return false;
          }
          Some(_) => {}
        }
      }
      true
    });
    if let Some(message) = bad {
      let mut error = CalcitErr::use_str(CalcitErrKind::Type, message);
      error.code = Some(String::from("E_INVALID_TRAIT_SCHEMA"));
      return Err(error);
    }
  }
  Ok(())
}

pub(super) fn trait_requires_error(message: String) -> CalcitErr {
  let mut error = CalcitErr::use_str(CalcitErrKind::Type, message);
  error.code = Some(String::from("E_INVALID_TRAIT_SCHEMA"));
  error
}

/// Read the evaluated `requires` list of a trait declaration.
fn trait_requires_from_value(form: &Calcit, name: &cirru_edn::EdnTag) -> Result<Vec<Arc<CalcitTrait>>, CalcitErr> {
  let Calcit::List(items) = form else {
    return Err(trait_requires_error(format!(
      "trait {name} expects its requires entries as a list of traits, but received: {form}"
    )));
  };
  items
    .iter()
    .map(|item| match item {
      Calcit::Trait(parent) => Ok(parent.to_owned()),
      other => Err(trait_requires_error(format!(
        "trait {name}: each requires entry must be a trait, but received: {other}"
      ))),
    })
    .collect()
}

fn collect_trait_impls(xs: &[Calcit], proc_name: &str) -> Result<Vec<Arc<CalcitImpl>>, CalcitErr> {
  let mut traits: Vec<Arc<CalcitImpl>> = Vec::with_capacity(xs.len());
  for item in xs {
    match item {
      Calcit::Impl(imp) => traits.push(imp.to_owned()),
      other => {
        return Err(CalcitErr::use_str(
          CalcitErrKind::Type,
          format!("{proc_name} expects trait impls as impls, but received: {other}"),
        ));
      }
    }
  }
  Ok(traits)
}

/// After attachment, reject duplicate nominal trait origins and verify every
/// impl finds impls for all traits its origin requires on the same type.
fn check_attached_trait_impls(impls: &[Arc<CalcitImpl>], proc_name: &str) -> Result<(), CalcitErr> {
  for (idx, imp) in impls.iter().enumerate() {
    let Some(origin) = imp.origin() else { continue };
    if impls[..idx].iter().any(|earlier| {
      earlier
        .origin()
        .is_some_and(|earlier_origin| earlier_origin.has_same_origin(origin))
    }) {
      let mut error = CalcitErr::use_str(
        CalcitErrKind::Type,
        format!(
          "{proc_name}: duplicate implementation of trait {} on the same type; a type has at most one implementation per nominal trait origin",
          origin.origin_label()
        ),
      );
      error.code = Some(String::from("E_DUPLICATE_TRAIT_IMPL"));
      return Err(error);
    }
  }
  for imp in impls {
    let Some(origin) = imp.origin() else { continue };
    let reachable = origin.normalized_reachable_traits().map_err(trait_requires_error)?;
    for required in reachable.iter().filter(|required| !required.has_same_origin(origin)) {
      let attached = impls.iter().any(|candidate| {
        candidate
          .origin()
          .is_some_and(|candidate_origin| candidate_origin.has_same_origin(required))
      });
      if !attached {
        let mut error = CalcitErr::use_str(
          CalcitErrKind::Type,
          format!(
            "{proc_name}: an impl of trait {} requires an impl of trait {} on the same type; attach one before or with it",
            origin.origin_label(),
            required.origin_label()
          ),
        );
        error.code = Some(String::from("E_MISSING_TRAIT_IMPL"));
        return Err(error);
      }
    }
  }
  Ok(())
}

pub fn struct_impl_traits(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() < 2 {
    return CalcitErr::err_nodes(
      CalcitErrKind::Arity,
      "&struct-def:impl-traits expected 2+ arguments, but received:",
      xs,
    );
  }
  match &xs[0] {
    Calcit::StructDef(struct_def) => {
      let mut next = struct_def.as_ref().clone();
      let mut next_impls = next.impls.clone();
      next_impls.extend(collect_trait_impls(&xs[1..], "&struct-def:impl-traits")?);
      check_attached_trait_impls(&next_impls, "&struct-def:impl-traits")?;
      next.impls = next_impls;
      Ok(Calcit::StructDef(Arc::new(next)))
    }
    other => CalcitErr::err_str(
      CalcitErrKind::Type,
      format!("&struct-def:impl-traits expected a struct definition, but received: {other}"),
    ),
  }
}

pub fn enum_impl_traits(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() < 2 {
    return CalcitErr::err_nodes(
      CalcitErrKind::Arity,
      "&enum-def:impl-traits expected 2+ arguments, but received:",
      xs,
    );
  }
  match &xs[0] {
    Calcit::EnumDef(enum_def) => {
      let mut next = enum_def.as_ref().clone();
      next.impls.extend(collect_trait_impls(&xs[1..], "&enum-def:impl-traits")?);
      check_attached_trait_impls(&next.impls, "&enum-def:impl-traits")?;
      Ok(Calcit::EnumDef(Arc::new(next)))
    }
    other => CalcitErr::err_str(
      CalcitErrKind::Type,
      format!("&enum-def:impl-traits expected an enum definition, but received: {other}"),
    ),
  }
}

pub fn impl_origin(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&impl:origin expected 1 argument, but received:", xs);
  }
  match &xs[0] {
    Calcit::Impl(imp) => match &imp.origin {
      Some(trait_def) => option_value::some(Calcit::Trait(trait_def.clone())),
      None => option_value::none(),
    },
    other => CalcitErr::err_str(CalcitErrKind::Type, format!("&impl:origin expected an impl, but received: {other}")),
  }
}

pub fn impl_get(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 2 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&impl:get expected 2 arguments, but received:", xs);
  }
  let name = match &xs[1] {
    Calcit::Tag(tag) => tag.ref_str(),
    Calcit::Str(s) => s.as_ref(),
    Calcit::Symbol { sym, .. } => sym.as_ref(),
    other => {
      let msg = format!(
        "&impl:get expects method name as tag/string/symbol, but received: {}",
        type_of(std::slice::from_ref(other))?.lisp_str()
      );
      return CalcitErr::err_str(CalcitErrKind::Type, msg);
    }
  };

  match &xs[0] {
    Calcit::Impl(imp) => match imp.get(name) {
      Some(value) => Ok(value.to_owned()),
      None => CalcitErr::err_str(
        CalcitErrKind::Type,
        format!("&impl:get cannot find method `{name}` in impl `{}`", imp.name),
      ),
    },
    other => CalcitErr::err_str(CalcitErrKind::Type, format!("&impl:get expected an impl, but received: {other}")),
  }
}

pub fn impl_nth(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 2 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&impl:nth expected 2 arguments, but received:", xs);
  }
  let index = match &xs[1] {
    Calcit::Number(n) if n.fract() == 0.0 && *n >= 0.0 => *n as usize,
    other => {
      let msg = format!(
        "&impl:nth expects a non-negative integer index, but received: {}",
        type_of(std::slice::from_ref(other))?.lisp_str()
      );
      return CalcitErr::err_str(CalcitErrKind::Type, msg);
    }
  };

  match &xs[0] {
    Calcit::Impl(imp) => match imp.values.get(index) {
      Some(value) => Ok(value.to_owned()),
      None => CalcitErr::err_str(
        CalcitErrKind::Type,
        format!("&impl:nth index {index} out of bounds for impl `{}`", imp.name),
      ),
    },
    other => CalcitErr::err_str(CalcitErrKind::Type, format!("&impl:nth expected an impl, but received: {other}")),
  }
}
