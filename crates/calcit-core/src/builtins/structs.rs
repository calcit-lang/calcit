use crate::builtins::option_value;
use std::collections::HashMap;
use std::ops::Rem;
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::builtins::meta::type_of;
use crate::calcit::CORE_NS;
use crate::calcit::data_shape::field_write_shape;
use crate::calcit::type_annotation::{collect_runtime_type_bindings, dedup_generic_names, validate_runtime_generic_where_bounds};
use crate::calcit::{
  Calcit, CalcitEnumDef, CalcitErr, CalcitErrKind, CalcitImpl, CalcitImport, CalcitList, CalcitProc, CalcitStructDef,
  CalcitStructValue, CalcitSyntax, CalcitTypeAnnotation, brief_type_of_value, format_proc_examples_hint, value_matches_type_annotation,
};

fn mark_fn_used_in_impl(value: &Calcit) -> Calcit {
  match value {
    Calcit::Fn { id, info } => {
      let mut updated = info.as_ref().to_owned();
      updated.usage.used_in_impl = true;
      Calcit::Fn {
        id: id.to_owned(),
        info: Arc::new(updated),
      }
    }
    _ => value.to_owned(),
  }
}

fn callable_type(value: &Calcit) -> Option<CalcitTypeAnnotation> {
  match value {
    Calcit::Fn { info, .. } => Some(CalcitTypeAnnotation::from_calcit_fn(info)),
    Calcit::Proc(proc) => proc
      .get_type_signature()
      .map(|signature| CalcitTypeAnnotation::from_proc_parts(signature.arg_types.clone(), signature.return_type.clone(), proc.arity())),
    _ => None,
  }
}

/// Parse an associated type binding value from `&impl::new` (runtime or static).
/// After `quote` evaluation, `Number`, `T`, or `(Option T)` arrive as bare symbols/lists;
/// re-quoting them lets the compact type parser handle builtins, generics, and compound types uniformly.
pub(crate) fn parse_impl_associated_type_form(form: &Calcit, generics: &[Arc<str>]) -> Arc<CalcitTypeAnnotation> {
  let requoted = match form {
    Calcit::Symbol { sym, .. } if !sym.starts_with('\'') && !sym.starts_with(':') => {
      Calcit::from(vec![Calcit::Syntax(CalcitSyntax::Quote, Arc::from(CORE_NS)), form.to_owned()])
    }
    _ => crate::calcit::type_annotation::declared_type_form(form),
  };
  let qualified = crate::builtins::meta::qualify_trait_member_type_form(&requoted, "");
  if generics.is_empty() {
    CalcitTypeAnnotation::parse_type_annotation_form(&qualified)
  } else {
    CalcitTypeAnnotation::parse_type_annotation_form_with_generics(&qualified, generics)
  }
}

/// Substitute `Self::Assoc` / `Self::Assoc<Args...>` projections inside `annotation`
/// using concrete or generic associated type bindings from a `defimpl` block.
pub(crate) fn substitute_self_assoc_types(
  annotation: &Arc<CalcitTypeAnnotation>,
  bindings: &[crate::calcit::CalcitAssociatedTypeBinding],
) -> Arc<CalcitTypeAnnotation> {
  if bindings.is_empty() {
    return annotation.clone();
  }
  match annotation.as_ref() {
    CalcitTypeAnnotation::AssocType(base, assoc, args) if matches!(base.as_ref(), CalcitTypeAnnotation::TypeVar(v) if crate::calcit::type_annotation::source_type_variable(v) == "Self") =>
    {
      let next_args: Vec<Arc<CalcitTypeAnnotation>> = args.iter().map(|a| substitute_self_assoc_types(a, bindings)).collect();
      if let Some(binding) = bindings.iter().find(|b| b.name.ref_str() == assoc.ref_str())
        && binding.params.len() == next_args.len()
      {
        if binding.params.is_empty() {
          return binding.ty.clone();
        }
        let mut subst = crate::calcit::type_annotation::TypeBindings::new();
        for (param, arg) in binding.params.iter().zip(next_args.iter()) {
          subst.insert(param.clone(), arg.clone());
          let stripped = crate::calcit::type_annotation::source_type_variable(param.trim_start_matches('\''));
          subst.insert(Arc::from(stripped), arg.clone());
          subst.insert(Arc::from(format!("'{stripped}")), arg.clone());
        }
        return binding.ty.substitute_type_vars(&subst);
      }
      Arc::new(CalcitTypeAnnotation::AssocType(base.clone(), assoc.clone(), Arc::new(next_args)))
    }
    CalcitTypeAnnotation::AssocType(base, assoc, args) => {
      let next_base = substitute_self_assoc_types(base, bindings);
      let next_args: Vec<Arc<CalcitTypeAnnotation>> = args.iter().map(|a| substitute_self_assoc_types(a, bindings)).collect();
      CalcitTypeAnnotation::project_associated_type_with_args(next_base, assoc.clone(), Arc::new(next_args))
    }
    CalcitTypeAnnotation::List(inner) => Arc::new(CalcitTypeAnnotation::List(substitute_self_assoc_types(inner, bindings))),
    CalcitTypeAnnotation::Set(inner) => Arc::new(CalcitTypeAnnotation::Set(substitute_self_assoc_types(inner, bindings))),
    CalcitTypeAnnotation::Ref(inner, open) => Arc::new(CalcitTypeAnnotation::Ref(substitute_self_assoc_types(inner, bindings), *open)),
    CalcitTypeAnnotation::Nullable(inner, origin) => Arc::new(CalcitTypeAnnotation::Nullable(
      substitute_self_assoc_types(inner, bindings),
      *origin,
    )),
    CalcitTypeAnnotation::Variadic(inner) => Arc::new(CalcitTypeAnnotation::Variadic(substitute_self_assoc_types(inner, bindings))),
    CalcitTypeAnnotation::Map(k, v) => Arc::new(CalcitTypeAnnotation::Map(
      substitute_self_assoc_types(k, bindings),
      substitute_self_assoc_types(v, bindings),
    )),
    CalcitTypeAnnotation::Tuple(items) => Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(
      items.iter().map(|i| substitute_self_assoc_types(i, bindings)).collect(),
    ))),
    CalcitTypeAnnotation::Struct(def, args) => Arc::new(CalcitTypeAnnotation::Struct(
      def.clone(),
      Arc::new(args.iter().map(|a| substitute_self_assoc_types(a, bindings)).collect()),
    )),
    CalcitTypeAnnotation::Enum(def, args) => Arc::new(CalcitTypeAnnotation::Enum(
      def.clone(),
      Arc::new(args.iter().map(|a| substitute_self_assoc_types(a, bindings)).collect()),
    )),
    CalcitTypeAnnotation::TypeRef(name, args) => Arc::new(CalcitTypeAnnotation::TypeRef(
      name.clone(),
      Arc::new(args.iter().map(|a| substitute_self_assoc_types(a, bindings)).collect()),
    )),
    CalcitTypeAnnotation::Fn(sig) => {
      let mut updated = sig.as_ref().clone();
      updated.arg_types = sig.arg_types.iter().map(|a| substitute_self_assoc_types(a, bindings)).collect();
      updated.return_type = substitute_self_assoc_types(&sig.return_type, bindings);
      updated.rest_type = sig.rest_type.as_ref().map(|r| substitute_self_assoc_types(r, bindings));
      updated.guard = sig.guard.as_ref().map(|g| substitute_self_assoc_types(g, bindings));
      Arc::new(CalcitTypeAnnotation::Fn(Arc::new(updated)))
    }
    _ => annotation.clone(),
  }
}

pub(crate) fn validate_trait_impl_associated_types(
  trait_def: &crate::calcit::CalcitTrait,
  associated_types: &[crate::calcit::CalcitAssociatedTypeBinding],
) -> Result<(), CalcitErr> {
  let missing: Vec<&str> = trait_def
    .associated_types
    .iter()
    .filter(|req| !associated_types.iter().any(|b| b.name.ref_str() == req.name.ref_str()))
    .map(|req| req.name.ref_str())
    .collect();
  if !missing.is_empty() {
    let mut error = CalcitErr::use_str(
      CalcitErrKind::Type,
      format!(
        "&impl::new does not conform to trait {}: missing associated type binding(s): {}",
        trait_def.name,
        missing.join(", ")
      ),
    );
    error.code = Some(String::from("E_TRAIT_ASSOC_TYPE_MISSING"));
    return Err(error);
  }
  let unexpected: Vec<&str> = associated_types
    .iter()
    .filter(|b| !trait_def.has_associated_type(b.name.ref_str()))
    .map(|b| b.name.ref_str())
    .collect();
  if !unexpected.is_empty() {
    let mut error = CalcitErr::use_str(
      CalcitErrKind::Type,
      format!(
        "&impl::new binds unknown associated type(s) for trait {}: {}",
        trait_def.name,
        unexpected.join(", ")
      ),
    );
    error.code = Some(String::from("E_TRAIT_ASSOC_TYPE_UNKNOWN"));
    return Err(error);
  }
  for binding in associated_types {
    if let Some(decl) = trait_def.associated_type_decl(binding.name.ref_str())
      && binding.arity() != decl.arity()
    {
      let mut error = CalcitErr::use_str(
        CalcitErrKind::Type,
        format!(
          "&impl::new associated type `{}` for trait {} expects {} type parameter(s), got {}",
          binding.name.ref_str(),
          trait_def.name,
          decl.arity(),
          binding.arity()
        ),
      );
      error.code = Some(String::from("E_TRAIT_ASSOC_TYPE_UNKNOWN"));
      return Err(error);
    }
  }
  Ok(())
}

fn validate_trait_impl_entries(
  trait_def: &crate::calcit::CalcitTrait,
  entries: &[(EdnTag, Calcit)],
  associated_types: &[crate::calcit::CalcitAssociatedTypeBinding],
) -> Result<(), CalcitErr> {
  validate_trait_impl_associated_types(trait_def, associated_types)?;
  let missing = trait_def
    .methods
    .iter()
    .filter(|method| !entries.iter().any(|(name, _)| name == *method))
    .map(ToString::to_string)
    .collect::<Vec<_>>();
  let unexpected = entries
    .iter()
    .filter(|(name, _)| !trait_def.has_method(name.ref_str()))
    .map(|(name, _)| name.to_string())
    .collect::<Vec<_>>();

  if !missing.is_empty() || !unexpected.is_empty() {
    let mut details = vec![];
    if !missing.is_empty() {
      details.push(format!("missing methods: {}", missing.join(" ")));
    }
    if !unexpected.is_empty() {
      details.push(format!("methods not declared by the trait: {}", unexpected.join(" ")));
    }
    return Err(CalcitErr::use_str(
      CalcitErrKind::Type,
      format!("&impl::new does not conform to trait {}: {}", trait_def.name, details.join("; ")),
    ));
  }

  for (name, value) in entries {
    let Some(method_idx) = trait_def.method_index(name.ref_str()) else {
      continue;
    };
    let expected = trait_def
      .method_types
      .get(method_idx)
      .expect("trait method type must align with its name");
    let Some(actual) = callable_type(value) else {
      return Err(CalcitErr::use_str(
        CalcitErrKind::Type,
        format!(
          "&impl::new expects trait method .{} to be a function, but received: {value}",
          name.ref_str()
        ),
      ));
    };

    if matches!(expected.as_ref(), CalcitTypeAnnotation::DynFn) {
      continue;
    }
    // A builtin without registered type metadata is still callable, but there is
    // no useful signature evidence to compare. User functions always preserve
    // their arity and available hints through `from_calcit_fn` above.
    if matches!(value, Calcit::Proc(proc) if proc.get_type_signature().is_none()) {
      continue;
    }
    let expected = substitute_self_assoc_types(expected, associated_types);
    if !actual.is_compatible_with(expected.as_ref()) {
      return Err(CalcitErr::use_str(
        CalcitErrKind::Type,
        format!(
          "&impl::new method .{} does not match trait {} signature: expected {}, got {}",
          name.ref_str(),
          trait_def.name,
          expected.to_brief_string(),
          actual.to_brief_string()
        ),
      ));
    }
  }

  Ok(())
}

fn parse_type_var_form(form: &Calcit) -> Option<Arc<str>> {
  let Calcit::List(list) = form else {
    return None;
  };

  let head = list.first()?;
  let is_quote_head =
    matches!(head, Calcit::Syntax(CalcitSyntax::Quote, _)) || matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "quote");

  if !is_quote_head {
    return None;
  }

  match list.get(1) {
    Some(Calcit::Symbol { sym, .. }) => Some(sym.to_owned()),
    _ => None,
  }
}

fn parse_generics_list(form: &Calcit) -> Option<Vec<Arc<str>>> {
  let Calcit::List(items) = form else {
    return None;
  };

  let start = if matches!(items.first(), Some(Calcit::Proc(CalcitProc::List))) {
    1
  } else {
    0
  };

  let mut vars = Vec::with_capacity(items.len());
  for item in items.iter().skip(start) {
    if let Some(name) = parse_type_var_form(item) {
      vars.push(name);
      continue;
    }
    if let Calcit::Symbol { sym, .. } = item {
      vars.push(sym.to_owned());
      continue;
    }
    return None;
  }
  Some(vars)
}

fn is_list_literal_head(form: &Calcit) -> bool {
  match form {
    Calcit::Symbol { sym, .. } => sym.as_ref() == "[]",
    Calcit::Proc(CalcitProc::List) => true,
    Calcit::Import(CalcitImport { ns, def, .. }) => ns.as_ref() == CORE_NS && def.as_ref() == "[]",
    Calcit::Macro { info, .. } => info.def_ns.as_ref() == CORE_NS && info.name.as_ref() == "[]",
    _ => false,
  }
}

fn is_where_map_head(form: &Calcit) -> bool {
  matches!(form, Calcit::Symbol { sym, .. } if sym.as_ref() == "{}")
    || matches!(form, Calcit::Proc(CalcitProc::NativeMap))
    || matches!(form, Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == CORE_NS && def.as_ref() == "{}")
    || matches!(form, Calcit::Macro { info, .. } if info.def_ns.as_ref() == CORE_NS && info.name.as_ref() == "{}")
}

fn normalize_where_bounds_form(form: &Calcit) -> Option<Calcit> {
  match form {
    Calcit::Map(_) => Some(form.to_owned()),
    Calcit::List(items) => {
      if items.first().is_some_and(is_where_map_head) {
        Some(form.to_owned())
      } else if items.first().is_some_and(is_list_literal_head) && items.get(1).is_some_and(is_where_map_head) {
        Some(Calcit::List(Arc::new(CalcitList::Vector(items.iter().skip(1).cloned().collect()))))
      } else {
        None
      }
    }
    _ => None,
  }
}

fn parse_where_bounds(form: &Calcit, generics: &[Arc<str>]) -> Option<Vec<crate::calcit::CalcitGenericBound>> {
  let normalized = normalize_where_bounds_form(form)?;
  Some(CalcitTypeAnnotation::parse_where_bounds_form(&normalized, generics, true))
}

pub fn new_impl(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.is_empty() {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&impl::new expected arguments, but received none:", xs);
  }
  let (name_id, origin) = match &xs[0] {
    Calcit::Trait(trait_def) => (trait_def.name.to_owned(), Some(trait_def.to_owned())),
    Calcit::Symbol { sym, .. } => (EdnTag(sym.to_owned()), None),
    Calcit::Tag(k) => (k.to_owned(), None),
    Calcit::Str(s) => (EdnTag(s.to_owned()), None),
    a => {
      let msg = format!(
        "&impl::new requires a trait or name (symbol/tag/string), but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeImplNew).unwrap_or_default();
      return CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint);
    }
  };

  let mut entries: Vec<(EdnTag, Calcit)> = Vec::with_capacity(xs.len().saturating_sub(1));
  let mut associated_types: Vec<crate::calcit::CalcitAssociatedTypeBinding> = Vec::new();
  let items: Vec<Calcit> = if let [_, Calcit::Impl(source)] = xs {
    associated_types.extend(source.associated_types.iter().cloned());
    source
      .fields
      .iter()
      .zip(source.values.iter())
      .map(|(field, value)| Calcit::from(vec![Calcit::Tag(field.clone()), value.clone()]))
      .collect()
  } else {
    xs.iter().skip(1).cloned().collect()
  };
  for item in &items {
    let (name, value) = match item {
      Calcit::List(pair) => match (pair.first(), pair.get(1), pair.get(2)) {
        (Some(name), Some(value), None) => (name, value),
        _ => {
          let msg = format!("&impl::new expects (field value) pairs, but received: {item}");
          let hint = format_proc_examples_hint(&CalcitProc::NativeImplNew).unwrap_or_default();
          return CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint);
        }
      },
      Calcit::Enum(enum_value) => match (enum_value.extra.first(), enum_value.extra.get(1)) {
        (Some(value), None) => (enum_value.tag.as_ref(), value),
        _ => {
          let msg = format!("&impl::new expects (field value) pairs, but received: {item}");
          let hint = format_proc_examples_hint(&CalcitProc::NativeImplNew).unwrap_or_default();
          return CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint);
        }
      },
      other => {
        let msg = format!("&impl::new expects pair lists or tuples, but received: {other}");
        let hint = format_proc_examples_hint(&CalcitProc::NativeImplNew).unwrap_or_default();
        return CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint);
      }
    };

    let field_name = match name {
      Calcit::Symbol { sym, .. } | Calcit::Str(sym) => EdnTag(sym.to_owned()),
      Calcit::Tag(tag) => tag.to_owned(),
      Calcit::Method(sym, _) => EdnTag(sym.to_owned()),
      other => {
        let msg = format!("&impl::new field expects tag/symbol/string/.method, but received: {other}");
        let hint = format_proc_examples_hint(&CalcitProc::NativeImplNew).unwrap_or_default();
        return CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint);
      }
    };
    if field_name.ref_str() == "&associated-types" {
      let Calcit::List(bindings_list) = value else {
        return CalcitErr::err_str(
          CalcitErrKind::Type,
          format!("&impl::new :&associated-types expects a list of (name type) pairs, got: {value}"),
        );
      };
      for binding in bindings_list.iter() {
        let Calcit::List(pair) = binding else {
          return CalcitErr::err_str(
            CalcitErrKind::Type,
            format!("&impl::new :&associated-types expects (name type) pairs, got: {binding}"),
          );
        };
        if pair.len() != 2 {
          return CalcitErr::err_str(
            CalcitErrKind::Type,
            format!("&impl::new :&associated-types expects (name type) pairs, got: {binding}"),
          );
        }
        let (assoc_name, assoc_params) = match pair.first().unwrap() {
          Calcit::Tag(tag) => (tag.to_owned(), vec![]),
          Calcit::Symbol { sym, .. } | Calcit::Str(sym) => (EdnTag::new(sym.trim_start_matches('\'')), vec![]),
          Calcit::List(header) if header.len() >= 2 => {
            let head_name = match header.first().unwrap() {
              Calcit::Tag(tag) => tag.to_owned(),
              Calcit::Symbol { sym, .. } | Calcit::Str(sym) => EdnTag::new(sym.trim_start_matches('\'')),
              other => {
                return CalcitErr::err_str(
                  CalcitErrKind::Type,
                  format!("&impl::new GAT associated type name expects tag/symbol, got: {other}"),
                );
              }
            };
            let mut params = Vec::with_capacity(header.len() - 1);
            for p in header.iter().skip(1) {
              let param_name = match p {
                Calcit::Tag(tag) => tag.ref_str().to_owned(),
                Calcit::Symbol { sym, .. } | Calcit::Str(sym) => sym.trim_start_matches('\'').to_owned(),
                other => {
                  return CalcitErr::err_str(
                    CalcitErrKind::Type,
                    format!("&impl::new GAT associated type parameter expects tag/symbol, got: {other}"),
                  );
                }
              };
              params.push(Arc::from(param_name));
            }
            (head_name, params)
          }
          other => {
            return CalcitErr::err_str(
              CalcitErrKind::Type,
              format!("&impl::new associated type name expects tag/symbol or (Name Param...), got: {other}"),
            );
          }
        };
        if associated_types.iter().any(|existing| existing.name == assoc_name) {
          return CalcitErr::err_str(
            CalcitErrKind::Type,
            format!("&impl::new duplicated associated type: {}", assoc_name.ref_str()),
          );
        }
        let assoc_ty = parse_impl_associated_type_form(pair.get(1).unwrap(), &[]);
        associated_types.push(crate::calcit::CalcitAssociatedTypeBinding::generic(
          assoc_name,
          assoc_params,
          assoc_ty,
        ));
      }
      continue;
    }
    let value = mark_fn_used_in_impl(value);
    entries.push((field_name, value));
  }

  entries.sort_by(|a, b| a.0.ref_str().cmp(b.0.ref_str()));
  for idx in 1..entries.len() {
    if entries[idx - 1].0 == entries[idx].0 {
      return CalcitErr::err_str(
        CalcitErrKind::Unexpected,
        format!("&impl::new duplicated field: {}", entries[idx].0),
      );
    }
  }

  if let Some(trait_def) = origin.as_ref() {
    validate_trait_impl_entries(trait_def, &entries, &associated_types)?;
  }

  let fields: Vec<EdnTag> = entries.iter().map(|(tag, _)| tag.to_owned()).collect();
  let values: Vec<Calcit> = entries.into_iter().map(|(_, v)| v).collect();

  Ok(Calcit::Impl(Arc::new(CalcitImpl {
    name: name_id,
    origin,
    fields: Arc::new(fields),
    values: Arc::new(values),
    associated_types: Arc::new(associated_types),
  })))
}

pub fn new_struct(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.is_empty() {
    let hint = format_proc_examples_hint(&CalcitProc::NativeStructNew).unwrap_or_default();
    return CalcitErr::err_nodes_with_hint(CalcitErrKind::Arity, "&struct-def:new expects a name, but received none:", xs, hint);
  }

  let name_id: EdnTag = match &xs[0] {
    Calcit::Tag(k) => k.to_owned(),
    a => {
      let msg = format!(
        "&struct-def:new expects a tag name, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructNew).unwrap_or_default();
      return CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint);
    }
  };

  let mut generics: Vec<Arc<str>> = vec![];
  let mut start_idx = 1;
  if let Some(generics_form) = xs.get(1).and_then(parse_generics_list) {
    generics = generics_form;
    start_idx = 2;
  }
  let mut where_bounds = vec![];
  if let Some(form) = xs.get(start_idx).and_then(|form| parse_where_bounds(form, generics.as_slice())) {
    where_bounds = form;
    start_idx += 1;
  }

  let mut fields: Vec<(EdnTag, Arc<CalcitTypeAnnotation>, Option<Calcit>)> = vec![];
  for item in xs.iter().skip(start_idx) {
    match item {
      Calcit::List(xs) if xs.len() <= 3 => match (xs.first(), xs.get(1), xs.get(2)) {
        (Some(name), Some(type_expr), default_value) => {
          let field_name = match name {
            Calcit::Symbol { sym, .. } | Calcit::Str(sym) => EdnTag(sym.to_owned()),
            Calcit::Tag(tag) => tag.to_owned(),
            other => {
              let msg = format!("&struct-def:new field expects a tag/symbol, but received: {other}");
              let hint = format_proc_examples_hint(&CalcitProc::NativeStructNew).unwrap_or_default();
              return CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint);
            }
          };
          // Report malformed compact `quote $ …` field types instead of widening them to Dynamic.
          if let Some(Err(message)) = crate::calcit::type_expr::desugar_quoted_form(type_expr) {
            return Err(CalcitErr::use_msg_stack_location_with_code(
              CalcitErrKind::Type,
              format!("&struct-def:new field `{field_name}` has invalid compact type expression: {message}"),
              "E_TYPE_EXPR_SYNTAX",
              &crate::call_stack::CallStackList::default(),
              type_expr
                .get_location()
                .or_else(|| crate::calcit::type_expr::first_location(type_expr)),
            ));
          }
          let field_type = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(type_expr, generics.as_slice());
          if let Err(e) = field_type.validate_applied_type_args() {
            let hint = format_proc_examples_hint(&CalcitProc::NativeStructNew).unwrap_or_default();
            return CalcitErr::err_str_with_hint(
              CalcitErrKind::Type,
              format!("&struct-def:new field `{field_name}` has invalid type annotation: {e}"),
              hint,
            );
          }
          let default_value = match default_value.map(|form| check_struct_field_default(form, &field_type)).transpose() {
            Ok(value) => value,
            Err(message) => {
              let hint = format_proc_examples_hint(&CalcitProc::NativeStructNew).unwrap_or_default();
              return CalcitErr::err_str_with_hint(
                CalcitErrKind::Type,
                format!("&struct-def:new field `{field_name}` has an invalid default: {message}"),
                hint,
              );
            }
          };
          fields.push((field_name, field_type, default_value));
        }
        (Some(_), None, _) => {
          let hint = format_proc_examples_hint(&CalcitProc::NativeStructNew).unwrap_or_default();
          return CalcitErr::err_str_with_hint(
            CalcitErrKind::Arity,
            "&struct-def:new field expects a pair (field type), but received only a field name",
            hint,
          );
        }
        _ => {
          let msg = format!("&struct-def:new field expects a pair list, but received: {item}");
          let hint = format_proc_examples_hint(&CalcitProc::NativeStructNew).unwrap_or_default();
          return CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint);
        }
      },
      other => {
        let msg = format!("&struct-def:new expects field entries as lists, but received: {other}");
        let hint = format_proc_examples_hint(&CalcitProc::NativeStructNew).unwrap_or_default();
        return CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint);
      }
    }
  }

  let declaration_fields: Vec<EdnTag> = fields.iter().map(|(name, _, _)| name.to_owned()).collect();
  fields.sort_by(|a, b| a.0.ref_str().cmp(b.0.ref_str()));
  for idx in 1..fields.len() {
    if fields[idx - 1].0 == fields[idx].0 {
      return CalcitErr::err_str(
        CalcitErrKind::Unexpected,
        format!("&struct-def:new duplicated field: {}", fields[idx].0),
      );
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

  Ok(Calcit::StructDef(Arc::new(CalcitStructDef {
    field_defaults: Arc::new(field_defaults),
    definition_ref: None,
    name: name_id,
    fields: Arc::new(field_names),
    declaration_fields: Some(Arc::new(declaration_fields)),
    field_types: Arc::new(field_types),
    generics: Arc::new(generics),
    where_bounds: Arc::new(where_bounds),
    impls: vec![],
  })))
}

/// Field defaults are literal constants, so preprocess can place them at any
/// call site without evaluating code in the declaring namespace. `form` is the
/// quoted source form from `defstruct`.
fn check_struct_field_default(form: &Calcit, field_type: &CalcitTypeAnnotation) -> Result<Calcit, String> {
  let Some(value) = crate::calcit::struct_field_default_from_code(form) else {
    return Err(format!(
      "expected a literal Number, String, Tag, Bool, or an empty `[]`, `{{}}` or `#{{}}`, but received: {form}"
    ));
  };
  if field_type.is_option_type() {
    return Err(
      "an Option field already defaults to `Option :none`; declare the field as its inner type to give it a value".to_owned(),
    );
  }
  if matches!(field_type, CalcitTypeAnnotation::TypeVar(_)) {
    return Err("a field typed by a generic parameter cannot have a literal default".to_owned());
  }
  if !crate::calcit::value_matches_type_annotation(&value, field_type) {
    return Err(format!("{value} does not match the field type {}", field_type.to_brief_string()));
  }
  Ok(value)
}

/// Build the runtime value of a `defunion`. Member checks happen in preprocess,
/// where the member forms resolve against the program.
pub fn new_union(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let name = match xs.first() {
    Some(Calcit::Tag(k)) => k.to_owned(),
    other => {
      return CalcitErr::err_str(
        CalcitErrKind::Type,
        format!("&union-def:new expects a tag name, but received: {other:?}"),
      );
    }
  };
  if xs.len() < 3 {
    return CalcitErr::err_str(
      CalcitErrKind::Arity,
      format!("&union-def:new expects at least two member types for {name}"),
    );
  }
  Ok(Calcit::UnionDef(Arc::new(crate::calcit::CalcitUnionDef::new(
    name,
    xs[1..].to_vec(),
  ))))
}

pub fn new_enum(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() < 2 {
    let hint = format_proc_examples_hint(&CalcitProc::NativeEnumNew).unwrap_or_default();
    return CalcitErr::err_nodes_with_hint(
      CalcitErrKind::Arity,
      "&enum-def:new expects a name and variants, but received none:",
      xs,
      hint,
    );
  }

  let name_id: EdnTag = match &xs[0] {
    Calcit::Tag(k) => k.to_owned(),
    a => {
      let msg = format!(
        "&enum-def:new expects a tag name, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeEnumNew).unwrap_or_default();
      return CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint);
    }
  };

  let mut generics: Vec<Arc<str>> = vec![];
  let mut start_idx = 1;
  if let Some(generics_form) = xs.get(1).and_then(parse_generics_list) {
    generics = generics_form;
    start_idx = 2;
  }
  let mut where_bounds = vec![];
  if let Some(form) = xs.get(start_idx).and_then(|form| parse_where_bounds(form, generics.as_slice())) {
    where_bounds = form;
    start_idx += 1;
  }

  if start_idx >= xs.len() {
    let hint = format_proc_examples_hint(&CalcitProc::NativeEnumNew).unwrap_or_default();
    return CalcitErr::err_nodes_with_hint(CalcitErrKind::Arity, "&enum-def:new expects at least one variant:", xs, hint);
  }

  let mut variants: Vec<(EdnTag, Calcit)> = vec![];
  for item in xs.iter().skip(start_idx) {
    match item {
      Calcit::List(xs) => {
        let tag = match xs.first() {
          Some(Calcit::Symbol { sym, .. }) => EdnTag(sym.to_owned()),
          Some(Calcit::Tag(k)) => k.to_owned(),
          Some(other) => {
            let msg = format!("&enum-def:new variant expects a tag, but received: {other}");
            let hint = format_proc_examples_hint(&CalcitProc::NativeEnumNew).unwrap_or_default();
            return CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint);
          }
          None => {
            let hint = format_proc_examples_hint(&CalcitProc::NativeEnumNew).unwrap_or_default();
            return CalcitErr::err_str_with_hint(
              CalcitErrKind::Arity,
              "&enum-def:new variant expects a tag and payload types, but received an empty list",
              hint,
            );
          }
        };

        let payloads = xs.drop_left();
        let payload_list = Calcit::List(Arc::new(CalcitList::Vector(payloads.to_vec())));
        variants.push((tag, payload_list));
      }
      other => {
        let msg = format!("&enum-def:new expects variants as lists, but received: {other}");
        let hint = format_proc_examples_hint(&CalcitProc::NativeEnumNew).unwrap_or_default();
        return CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint);
      }
    }
  }

  let declaration_variants: Vec<EdnTag> = variants.iter().map(|(tag, _)| tag.to_owned()).collect();
  variants.sort_by(|a, b| a.0.ref_str().cmp(b.0.ref_str()));
  for idx in 1..variants.len() {
    if variants[idx - 1].0 == variants[idx].0 {
      return CalcitErr::err_str(
        CalcitErrKind::Unexpected,
        format!("&enum-def:new duplicated variant: {}", variants[idx].0),
      );
    }
  }

  let fields: Vec<EdnTag> = variants.iter().map(|(tag, _)| tag.to_owned()).collect();
  let values: Vec<Calcit> = variants.iter().map(|(_, value)| value.to_owned()).collect();

  let mut struct_ref = CalcitStructDef::from_fields(name_id, fields);
  struct_ref.declaration_fields = Some(Arc::new(declaration_variants));
  dedup_generic_names(&mut generics);
  struct_ref.generics = Arc::new(generics);
  struct_ref.where_bounds = Arc::new(where_bounds);
  struct_ref.impls = vec![Arc::new(enum_prototype_marker())];

  let struct_value = CalcitStructValue::from_values(Arc::new(struct_ref), values);

  match CalcitEnumDef::from_struct(struct_value) {
    Ok(enum_def) => Ok(Calcit::EnumDef(Arc::new(enum_def))),
    Err(msg) => CalcitErr::err_str(CalcitErrKind::Type, format!("&enum-def:new failed to build enum: {msg}")),
  }
}

fn enum_prototype_marker() -> CalcitImpl {
  CalcitImpl {
    name: EdnTag::new("enum-prototype"),
    origin: None,
    fields: Arc::new(vec![]),
    values: Arc::new(vec![]),
    associated_types: Arc::new(vec![]),
  }
}

/// Create a loose struct from key-value pairs: `?{} :field1 val1 :field2 val2`
/// Fields are sorted alphabetically, mirroring named struct behaviour.
pub fn call_loose_struct(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len().rem(2) != 0 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "?{} expected pairs of :field value, but received:", xs);
  }
  let size = xs.len() / 2;
  // Collect (field, value) pairs, validate all keys are tags
  let mut pairs: Vec<(EdnTag, Calcit)> = Vec::with_capacity(size);
  for chunk in xs.chunks(2) {
    match &chunk[0] {
      Calcit::Tag(tag) => {
        pairs.push((tag.to_owned(), chunk[1].to_owned()));
      }
      other => {
        return CalcitErr::err_str(
          CalcitErrKind::Type,
          format!("?{{}} expected tag as field name, but received: {}", other.lisp_str()),
        );
      }
    }
  }
  // Sort by field name (struct fields are always sorted)
  pairs.sort_by(|a, b| a.0.ref_str().cmp(b.0.ref_str()));
  // Check for duplicate fields
  for i in 1..pairs.len() {
    if pairs[i].0 == pairs[i - 1].0 {
      return CalcitErr::err_str(
        CalcitErrKind::Type,
        format!("?{{}} received duplicate field: :{}", pairs[i].0.ref_str()),
      );
    }
  }
  let fields: Vec<EdnTag> = pairs.iter().map(|(f, _)| f.to_owned()).collect();
  let values: Vec<Calcit> = pairs.into_iter().map(|(_, v)| v).collect();
  Ok(Calcit::Struct(CalcitStructValue::from_anonymous_pairs(fields, values)))
}

/// Direct indexed access to a struct field: `&struct:nth struct_value index`
/// This is the optimized path emitted by the preprocessor when the field index is known at compile time.
pub fn struct_nth(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  // Accept 2 or 3 args: (struct, idx) or (struct, idx, :field-tag)
  // The optional field tag guards generated code against stale schema indices.
  if xs.len() < 2 || xs.len() > 3 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&struct:nth expected 2-3 arguments, but received:", xs);
  }
  match (&xs[0], &xs[1]) {
    (Calcit::Struct(CalcitStructValue { values, struct_ref }), Calcit::Number(n)) => {
      let idx = checked_struct_index(*n, "&struct:nth")?;
      if idx < values.len() {
        if let Some(field) = xs.get(2) {
          let Calcit::Tag(field_tag) = field else {
            return CalcitErr::err_str(
              CalcitErrKind::Type,
              format!("&struct:nth expected an optional field tag, but received: {}", field.lisp_str()),
            );
          };
          let Some(expected_tag) = struct_ref.fields.get(idx) else {
            return CalcitErr::err_str(
              CalcitErrKind::Arity,
              format!("&struct:nth struct `{}` is missing field metadata at index {idx}", struct_ref.name),
            );
          };
          if expected_tag != field_tag {
            return CalcitErr::err_str(
              CalcitErrKind::Type,
              format!("&struct:nth index {idx} expects field `:{expected_tag}`, but received `:{field_tag}`"),
            );
          }
        }
        Ok(values[idx].to_owned())
      } else {
        CalcitErr::err_str(
          CalcitErrKind::Arity,
          format!(
            "&struct:nth index {} out of range for struct `{}` with {} fields",
            idx,
            struct_ref.name,
            values.len()
          ),
        )
      }
    }
    (a, b) => CalcitErr::err_str(
      CalcitErrKind::Type,
      format!(
        "&struct:nth expected (struct, number), but received: {} {}",
        a.lisp_str(),
        b.lisp_str()
      ),
    ),
  }
}

/// Get the field tag (name) at a given index: `&struct:field-tag struct_value index`
pub fn struct_field_tag(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 2 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&struct:field-tag expected 2 arguments, but received:", xs);
  }
  match (&xs[0], &xs[1]) {
    (Calcit::Struct(CalcitStructValue { struct_ref, .. }), Calcit::Number(n)) => {
      let idx = *n as usize;
      if idx < struct_ref.fields.len() {
        Ok(Calcit::Tag(struct_ref.fields[idx].to_owned()))
      } else {
        CalcitErr::err_str(
          CalcitErrKind::Arity,
          format!(
            "&struct:field-tag index {} out of range for struct `{}` with {} fields",
            idx,
            struct_ref.name,
            struct_ref.fields.len()
          ),
        )
      }
    }
    (a, b) => CalcitErr::err_str(
      CalcitErrKind::Type,
      format!(
        "&struct:field-tag expected (struct, number), but received: {} {}",
        a.lisp_str(),
        b.lisp_str()
      ),
    ),
  }
}

/// Direct indexed assoc on a struct field: `&struct:assoc-at struct_value index :field value`
/// This is the optimized path emitted by the preprocessor when the field index is known at compile time.
pub fn struct_assoc_at(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  // 4 args: (struct, idx, :field-tag, value)
  // Keep the field tag as a runtime consistency check so a stale index cannot
  // silently update an adjacent field after schema drift.
  if xs.len() != 4 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&struct:assoc-at expected 4 arguments, but received:", xs);
  }
  match (&xs[0], &xs[1], &xs[2]) {
    (Calcit::Struct(CalcitStructValue { struct_ref, values }), Calcit::Number(n), Calcit::Tag(field_tag)) => {
      let idx = checked_struct_index(*n, "&struct:assoc-at")?;
      if idx < values.len() {
        let Some(expected_tag) = struct_ref.fields.get(idx) else {
          return CalcitErr::err_str(
            CalcitErrKind::Arity,
            format!(
              "&struct:assoc-at struct `{}` is missing field metadata at index {idx}",
              struct_ref.name
            ),
          );
        };
        if expected_tag != field_tag {
          return CalcitErr::err_str(
            CalcitErrKind::Type,
            format!("&struct:assoc-at index {idx} expects field `:{expected_tag}`, but received `:{field_tag}`"),
          );
        }
        check_struct_field_write(struct_ref, idx, &xs[3], "&struct:assoc-at")?;
        let mut new_values = values.to_vec();
        xs[3].clone_into(&mut new_values[idx]);
        Ok(Calcit::Struct(CalcitStructValue::from_values(struct_ref.to_owned(), new_values)))
      } else {
        CalcitErr::err_str(
          CalcitErrKind::Arity,
          format!(
            "&struct:assoc-at index {} out of range for struct `{}` with {} fields",
            idx,
            struct_ref.name,
            values.len()
          ),
        )
      }
    }
    (a, b, field) => CalcitErr::err_str(
      CalcitErrKind::Type,
      format!(
        "&struct:assoc-at expected (struct, number, tag), but received: {} {} {}",
        a.lisp_str(),
        b.lisp_str(),
        field.lisp_str()
      ),
    ),
  }
}

/// Optimized `&struct:with` — field indices pre-resolved at compile time.
/// Args: (struct, idx1, :tag1, val1, idx2, :tag2, val2, ...)
/// Tags are carried for JS codegen; Rust runtime uses indices directly.
pub fn struct_with_at(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.is_empty() || !(xs.len() - 1).is_multiple_of(3) {
    return CalcitErr::err_nodes(
      CalcitErrKind::Arity,
      "&struct:with-at expected (struct, idx, tag, val, ...) triples, but received:",
      xs,
    );
  }
  match &xs[0] {
    Calcit::Struct(CalcitStructValue { struct_ref, values }) => {
      let mut new_values = values.to_vec();
      let triple_count = (xs.len() - 1) / 3;
      for i in 0..triple_count {
        let base = 1 + i * 3;
        match (&xs[base], &xs[base + 1]) {
          (Calcit::Number(n), Calcit::Tag(field_tag)) => {
            let idx = checked_struct_index(*n, "&struct:with-at")?;
            if idx < new_values.len() {
              let Some(expected_tag) = struct_ref.fields.get(idx) else {
                return CalcitErr::err_str(
                  CalcitErrKind::Arity,
                  format!(
                    "&struct:with-at struct `{}` is missing field metadata at index {idx}",
                    struct_ref.name
                  ),
                );
              };
              if expected_tag != field_tag {
                return CalcitErr::err_str(
                  CalcitErrKind::Type,
                  format!("&struct:with-at index {idx} expects field `:{expected_tag}`, but received `:{field_tag}`"),
                );
              }
              check_struct_field_write(struct_ref, idx, &xs[base + 2], "&struct:with-at")?;
              xs[base + 2].clone_into(&mut new_values[idx]);
            } else {
              return CalcitErr::err_str(
                CalcitErrKind::Arity,
                format!(
                  "&struct:with-at index {} out of range for struct `{}` with {} fields",
                  idx,
                  struct_ref.name,
                  new_values.len()
                ),
              );
            }
          }
          (index, field) => {
            return CalcitErr::err_str(
              CalcitErrKind::Type,
              format!(
                "&struct:with-at expected number index and tag, but received: {} {}",
                index.lisp_str(),
                field.lisp_str()
              ),
            );
          }
        }
      }
      Ok(Calcit::Struct(CalcitStructValue::from_values(struct_ref.to_owned(), new_values)))
    }
    a => CalcitErr::err_str(
      CalcitErrKind::Type,
      format!("&struct:with-at expected a struct value, but received: {}", a.lisp_str()),
    ),
  }
}

fn checked_struct_index(value: f64, operation: &str) -> Result<usize, CalcitErr> {
  if !value.is_finite() || value < 0.0 || value.fract() != 0.0 || value > usize::MAX as f64 {
    return Err(CalcitErr::use_str(
      CalcitErrKind::Type,
      format!("{operation} expected a non-negative integer index, but received: {value}"),
    ));
  }
  Ok(value as usize)
}

pub fn call_struct(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.is_empty() {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&%{{}} expected a StructDef, but received:", xs);
  }
  match &xs[0] {
    Calcit::StructDef(struct_def) => construct_struct_values(struct_def, &xs[1..]),
    Calcit::Struct(_) => CalcitErr::err_str(
      CalcitErrKind::Type,
      "&%{} requires a struct (from defstruct) as prototype, not a struct instance; use defstruct to define the type",
    ),
    a => {
      let msg = format!(
        "&%{{}} requires a struct as prototype, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStruct).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
  }
}

fn construct_struct_values(struct_ref: &Arc<CalcitStructDef>, pairs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if !pairs.len().is_multiple_of(2) {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&%{{}} expected pairs, but received:", pairs);
  }
  let size = pairs.len() / 2;
  if size != struct_ref.fields.len() {
    return CalcitErr::err_str(
      CalcitErrKind::Arity,
      format!(
        "&%{{}} unexpected number of fields. Expected {}, but received {}",
        struct_ref.fields.len(),
        size
      ),
    );
  }
  let mut values: Vec<Option<Calcit>> = vec![None; struct_ref.fields.len()];
  let mut seen_positions: Vec<bool> = vec![false; struct_ref.fields.len()];
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();

  for idx in 0..size {
    let k_idx = idx * 2;
    let v_idx = k_idx + 1;
    match &pairs[k_idx] {
      Calcit::Tag(s) => match struct_ref.index_of(s.ref_str()) {
        Some(pos) => {
          if seen_positions[pos] {
            return CalcitErr::err_str(CalcitErrKind::Type, format!("&%{{{{}}}} duplicate field: :{}", s.ref_str()));
          }
          seen_positions[pos] = true;
          check_struct_field_write(struct_ref, pos, &pairs[v_idx], "&%{}")?;
          if let Some(expected_type) = struct_ref.field_types.get(pos) {
            collect_runtime_type_bindings(&pairs[v_idx], expected_type.as_ref(), &mut bindings);
          }
          values[pos] = Some(pairs[v_idx].clone());
        }
        None => {
          return CalcitErr::err_str(
            CalcitErrKind::Type,
            format!("&%{{}} unexpected field `{s}` for struct: {:?}", struct_ref.fields),
          );
        }
      },
      Calcit::Symbol { sym: s, .. } | Calcit::Str(s) => match struct_ref.index_of(s) {
        Some(pos) => {
          if seen_positions[pos] {
            return CalcitErr::err_str(CalcitErrKind::Type, format!("&%{{{{}}}} duplicate field: :{s}"));
          }
          seen_positions[pos] = true;
          check_struct_field_write(struct_ref, pos, &pairs[v_idx], "&%{}")?;
          if let Some(expected_type) = struct_ref.field_types.get(pos) {
            collect_runtime_type_bindings(&pairs[v_idx], expected_type.as_ref(), &mut bindings);
          }
          values[pos] = Some(pairs[v_idx].clone());
        }
        None => {
          return CalcitErr::err_str(
            CalcitErrKind::Type,
            format!("&%{{}} unexpected field `{s}` for struct: {:?}", struct_ref.fields),
          );
        }
      },
      a => {
        let msg = format!(
          "&%{{}} requires field in string/tag, but received: {}",
          type_of(std::slice::from_ref(a))?.lisp_str()
        );
        let hint = format_proc_examples_hint(&CalcitProc::NativeStruct).unwrap_or_default();
        return CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint);
      }
    }
  }

  if let Err(msg) = validate_runtime_generic_where_bounds(&bindings, struct_ref.where_bounds.as_ref()) {
    return CalcitErr::err_str(
      CalcitErrKind::Type,
      format!("&%{{}} failed generic where-bound validation for `{}`: {msg}", struct_ref.name),
    );
  }

  let concrete_values = values
    .into_iter()
    .map(|slot| slot.expect("every struct field position was populated"))
    .collect::<Vec<_>>();
  Ok(Calcit::Struct(CalcitStructValue::from_values(
    struct_ref.to_owned(),
    concrete_values,
  )))
}

/// Takes a struct value and flattened key-value pairs, updates the struct, and raises an error when a key does not exist.
pub fn struct_with(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let args_size = xs.len();
  if args_size < 3 {
    return CalcitErr::err_nodes(
      CalcitErrKind::Arity,
      "&struct:with expected at least 3 arguments, but received:",
      xs,
    );
  }
  match &xs[0] {
    Calcit::Struct(struct_value @ CalcitStructValue { struct_ref, values: v0 }) => {
      if (args_size - 1).rem(2) == 0 {
        let size = (args_size - 1) / 2;
        let mut values: Vec<Calcit> = v0.to_vec();

        for idx in 0..size {
          let k_idx = idx * 2 + 1;
          let v_idx = k_idx + 1;
          match &xs[k_idx] {
            Calcit::Tag(s) => match struct_value.index_of(s.ref_str()) {
              Some(pos) => {
                check_dynamic_struct_field_write(struct_ref, pos, &xs[v_idx], "&struct:with")?;
                xs[v_idx].clone_into(&mut values[pos]);
              }
              None => {
                return CalcitErr::err_str(
                  CalcitErrKind::Type,
                  format!("&struct:with unexpected field `{s}` for struct: {:?}", struct_ref.fields),
                );
              }
            },
            Calcit::Symbol { sym: s, .. } | Calcit::Str(s) => match struct_value.index_of(s) {
              Some(pos) => {
                check_dynamic_struct_field_write(struct_ref, pos, &xs[v_idx], "&struct:with")?;
                xs[v_idx].clone_into(&mut values[pos]);
              }
              None => {
                return CalcitErr::err_str(
                  CalcitErrKind::Type,
                  format!("&struct:with unexpected field `{s}` for struct: {:?}", struct_ref.fields),
                );
              }
            },
            a => {
              let msg = format!(
                "&struct:with requires field in string/tag, but received: {}",
                type_of(std::slice::from_ref(a))?.lisp_str()
              );
              let hint = format_proc_examples_hint(&CalcitProc::NativeStructWith).unwrap_or_default();
              return CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint);
            }
          }
        }

        Ok(Calcit::Struct(CalcitStructValue::from_values(struct_ref.to_owned(), values)))
      } else {
        CalcitErr::err_nodes(CalcitErrKind::Arity, "&struct:with expected pairs, but received:", xs)
      }
    }
    a => {
      let msg = format!(
        "&struct:with requires a struct value as prototype, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructWith).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
  }
}

/// Checked non-throwing struct field update returning `Result<S, String>`.
/// Returns `Result :ok updated` when receiver is a struct and all `(field, value)` pairs
/// name existing fields whose values pass declared field type checks; otherwise returns
/// `Result :err message` without raising.
pub fn try_struct_with(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let args_size = xs.len();
  if args_size < 3 || !(args_size - 1).is_multiple_of(2) {
    return CalcitErr::err_nodes(
      CalcitErrKind::Arity,
      "&struct:try-with expected a struct and one or more key/value pairs, but received:",
      xs,
    );
  }
  let result_err = |msg: String| super::core_enum_value::value("Result", "err", vec![Calcit::new_str(msg)]);
  match &xs[0] {
    Calcit::Struct(struct_value @ CalcitStructValue { struct_ref, values: v0 }) => {
      let size = (args_size - 1) / 2;
      let mut values: Vec<Calcit> = v0.to_vec();

      for idx in 0..size {
        let k_idx = idx * 2 + 1;
        let v_idx = k_idx + 1;
        let field_name: &str = match &xs[k_idx] {
          Calcit::Tag(s) => s.ref_str(),
          Calcit::Symbol { sym: s, .. } | Calcit::Str(s) => s.as_ref(),
          a => {
            return result_err(format!(
              "&struct:try-with requires field in string/tag, but received: {}",
              type_of(std::slice::from_ref(a))?.lisp_str()
            ));
          }
        };
        let Some(pos) = struct_value.index_of(field_name) else {
          return result_err(format!(
            "&struct:try-with unexpected field `{field_name}` for struct: {:?}",
            struct_ref.fields
          ));
        };
        if let Err(err) = check_dynamic_struct_field_write(struct_ref, pos, &xs[v_idx], "&struct:try-with") {
          return result_err(err.msg);
        }
        xs[v_idx].clone_into(&mut values[pos]);
      }

      super::core_enum_value::value(
        "Result",
        "ok",
        vec![Calcit::Struct(CalcitStructValue::from_values(struct_ref.to_owned(), values))],
      )
    }
    a => result_err(format!(
      "&struct:try-with requires a struct value as prototype, but received: {}",
      type_of(std::slice::from_ref(a))?.lisp_str()
    )),
  }
}

pub fn get_impls(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let args_size = xs.len();
  if args_size != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&struct:impls expected 1 argument, but received:", xs);
  }
  match &xs[0] {
    Calcit::Struct(struct_value) => Ok(Calcit::from(
      struct_value
        .struct_ref
        .impls
        .iter()
        .cloned()
        .map(Calcit::Impl)
        .collect::<Vec<Calcit>>(),
    )),
    Calcit::Enum(enum_value) => Ok(Calcit::from(
      enum_value.impls().iter().cloned().map(Calcit::Impl).collect::<Vec<_>>(),
    )),
    a => {
      let msg = format!(
        "&struct:impls requires a struct value as prototype, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructImpls).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
  }
}

pub fn struct_from_map(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 2 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&struct:from-map expected 2 arguments, but received:", xs);
  }
  // first argument must be a Struct prototype
  let struct_ref: Arc<CalcitStructDef> = match &xs[0] {
    Calcit::StructDef(s) => s.to_owned(),
    a => {
      let msg = format!(
        "&struct:from-map requires a struct as prototype, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructFromMap).unwrap_or_default();
      return CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint);
    }
  };
  match &xs[1] {
    Calcit::Map(ys) => {
      // Reuse complete construction, including duplicate normalized keys,
      // deep field validation and existing generic where-bound checks.
      let mut args = Vec::with_capacity(ys.size() * 2);
      for (k, v) in ys {
        match k {
          Calcit::Str(_) | Calcit::Tag(_) => {
            args.push(k.clone());
            args.push(v.clone());
          }
          a => {
            let msg = format!(
              "&struct:from-map requires field in string/tag, but received: {}",
              type_of(std::slice::from_ref(a))?.lisp_str()
            );
            let hint = format_proc_examples_hint(&CalcitProc::NativeStructFromMap).unwrap_or_default();
            return CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint);
          }
        }
      }
      construct_struct_values(&struct_ref, &args)
    }
    b => {
      let msg = format!(
        "&struct:from-map requires a map as second argument, but received: {}",
        type_of(std::slice::from_ref(b))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructFromMap).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
  }
}

pub fn get_struct_name(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&struct:get-name expected a struct value, but received:", xs);
  }
  match &xs[0] {
    Calcit::Struct(CalcitStructValue { struct_ref, .. }) => Ok(Calcit::Tag(struct_ref.name.to_owned())),
    a => {
      let msg = format!(
        "&struct:get-name requires a struct value, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructGetName).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
  }
}

pub fn get_struct_def(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(
      CalcitErrKind::Arity,
      "&struct:definition expected a struct value, but received:",
      xs,
    );
  }
  match &xs[0] {
    Calcit::Struct(value) if value.is_anonymous() => option_value::none(),
    Calcit::Struct(CalcitStructValue { struct_ref, .. }) => option_value::some(Calcit::StructDef(struct_ref.to_owned())),
    a => {
      let msg = format!(
        "&struct:definition requires a struct value, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructDefinition).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
  }
}

pub fn turn_map(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&struct:to-map expected 1 argument, but received:", xs);
  }
  match &xs[0] {
    Calcit::Struct(CalcitStructValue { struct_ref, values, .. }) => {
      let mut ys: rpds::HashTrieMapSync<Calcit, Calcit> = rpds::HashTrieMap::new_sync();
      for idx in 0..struct_ref.fields.len() {
        ys.insert_mut(Calcit::Tag(struct_ref.fields[idx].to_owned()), values[idx].to_owned());
      }
      Ok(Calcit::Map(ys))
    }
    a => {
      let msg = format!(
        "&struct:to-map requires a struct value, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructToMap).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
  }
}

/// Checked non-throwing struct-to-map conversion returning `Option<Map<Tag, Dynamic>>` (`Some` for structs, `None` otherwise).
pub fn try_turn_map(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&struct:try-to-map expected 1 argument, but received:", xs);
  }
  match &xs[0] {
    Calcit::Struct(CalcitStructValue { struct_ref, values, .. }) => {
      let mut ys: rpds::HashTrieMapSync<Calcit, Calcit> = rpds::HashTrieMap::new_sync();
      for idx in 0..struct_ref.fields.len() {
        ys.insert_mut(Calcit::Tag(struct_ref.fields[idx].to_owned()), values[idx].to_owned());
      }
      option_value::some(Calcit::Map(ys))
    }
    _ => option_value::none(),
  }
}

pub fn matches(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 2 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&struct:matches? expected 2 arguments, but received:", xs);
  }
  // second argument is the target shape to compare against
  let right_struct: &CalcitStructDef = match &xs[1] {
    Calcit::Struct(CalcitStructValue { struct_ref, .. }) => struct_ref,
    Calcit::StructDef(struct_ref) => struct_ref,
    b => {
      let msg = format!(
        "&struct:matches? second argument requires a struct value or struct, but received: {}",
        type_of(std::slice::from_ref(b))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructMatches).unwrap_or_default();
      return CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint);
    }
  };
  match &xs[0] {
    Calcit::Struct(CalcitStructValue {
      struct_ref: left_struct, ..
    }) => Ok(Calcit::Bool(if right_struct.definition_ref.is_some() {
      // A known declaration is also used as nominal evidence by preprocessing.
      left_struct.same_nominal_definition(right_struct)
    } else {
      // Ownerless local patterns retain their structural matching semantics.
      left_struct.name == right_struct.name && left_struct.fields == right_struct.fields
    })),
    a => {
      let msg = format!(
        "&struct:matches? first argument requires a struct value, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructMatches).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
  }
}

pub fn count(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&struct:count expected 1 argument, but received:", xs);
  }
  match &xs[0] {
    Calcit::Struct(CalcitStructValue { struct_ref, .. }) => Ok(Calcit::Number(struct_ref.fields.len() as f64)),
    a => {
      let msg = format!(
        "&struct:count requires a struct value, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructCount).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
  }
}

pub fn contains_ques(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  match (xs.first(), xs.get(1)) {
    (Some(Calcit::Struct(struct_value)), Some(a)) => match a {
      Calcit::Str(k) | Calcit::Symbol { sym: k, .. } => Ok(Calcit::Bool(struct_value.index_of(k).is_some())),
      Calcit::Tag(k) => Ok(Calcit::Bool(struct_value.index_of(k.ref_str()).is_some())),
      a => {
        let msg = format!(
          "&struct:contains? requires a field in string/tag, but received: {}",
          type_of(std::slice::from_ref(a))?.lisp_str()
        );
        let hint = format_proc_examples_hint(&CalcitProc::NativeStructContains).unwrap_or_default();
        CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
      }
    },
    (Some(_), None) => {
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructContains).unwrap_or_default();
      CalcitErr::err_nodes_with_hint(
        CalcitErrKind::Arity,
        "&struct:contains? expected 2 arguments, but received:",
        xs,
        hint,
      )
    }
    (Some(a), Some(_)) => {
      let msg = format!(
        "&struct:contains? requires a struct value, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructContains).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
    (None, ..) => {
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructContains).unwrap_or_default();
      CalcitErr::err_nodes_with_hint(
        CalcitErrKind::Arity,
        "&struct:contains? expected 2 arguments, but received:",
        xs,
        hint,
      )
    }
  }
}

pub fn get(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  match (xs.first(), xs.get(1)) {
    (Some(Calcit::Struct(struct_value @ CalcitStructValue { values, struct_ref })), Some(a)) => {
      let field_name = match a {
        Calcit::Str(k) | Calcit::Symbol { sym: k, .. } => k.as_ref(),
        Calcit::Tag(k) => k.ref_str(),
        a => {
          let msg = format!(
            "&struct:get requires a field in string/tag, but received: {}",
            type_of(std::slice::from_ref(a))?.lisp_str()
          );
          let hint = format_proc_examples_hint(&CalcitProc::NativeStructGet).unwrap_or_default();
          return CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint);
        }
      };
      match struct_value.index_of(field_name) {
        Some(idx) => Ok(values[idx].to_owned()),
        None => CalcitErr::err_str(
          CalcitErrKind::Type,
          format!("&struct:get struct `{}` does not define field `:{field_name}`", struct_ref.name),
        ),
      }
    }
    (Some(_), None) => {
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructGet).unwrap_or_default();
      CalcitErr::err_nodes_with_hint(CalcitErrKind::Arity, "&struct:get expected 2 arguments, but received:", xs, hint)
    }
    (Some(a), Some(_)) => {
      let msg = format!(
        "&struct:get requires a struct value, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructGet).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
    (None, ..) => {
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructGet).unwrap_or_default();
      CalcitErr::err_nodes_with_hint(CalcitErrKind::Arity, "&struct:get expected 2 arguments, but received:", xs, hint)
    }
  }
}

/// Struct construction and updates share the declared field's runtime validation.
fn check_struct_field_write(struct_ref: &CalcitStructDef, pos: usize, value: &Calcit, operation: &str) -> Result<(), CalcitErr> {
  validate_struct_field_write(struct_ref, pos, value, operation, false)
}

/// Unresolved writes cannot borrow the static evidence of indexed lowering.
fn check_dynamic_struct_field_write(
  struct_ref: &CalcitStructDef,
  pos: usize,
  value: &Calcit,
  operation: &str,
) -> Result<(), CalcitErr> {
  validate_struct_field_write(struct_ref, pos, value, operation, true)
}

fn scalar_field_write_evidence(value: &Calcit, expected: &CalcitTypeAnnotation) -> Option<bool> {
  use CalcitTypeAnnotation as T;
  match expected {
    T::Never
    | T::Dynamic
    | T::JsObject
    | T::DynFn
    | T::Nil
    | T::Unit
    | T::Bool
    | T::Number
    | T::Numeric(_)
    | T::String
    | T::Symbol
    | T::Tag
    | T::Buffer
    | T::BufList
    | T::CirruQuote
    | T::FfiResource => Some(value_matches_type_annotation(value, expected)),
    T::Custom(family) if matches!(family.as_ref(), Calcit::Tag(tag) if matches!(tag.ref_str(), "struct" | "record")) => {
      Some(value_matches_type_annotation(value, expected))
    }
    T::Nullable(inner, _) => {
      if matches!(value, Calcit::Nil) {
        Some(true)
      } else {
        scalar_field_write_evidence(value, inner)
      }
    }
    _ => None,
  }
}

pub(crate) fn validate_struct_field_write(
  struct_ref: &CalcitStructDef,
  pos: usize,
  value: &Calcit,
  operation: &str,
  require_evidence: bool,
) -> Result<(), CalcitErr> {
  // Reuse the decoder's data contract, without decoding/coercing the value.
  // Construction/indexed calls retain their legacy fallback; unresolved
  // name-based writes require an actual proof and cannot use that fallback.
  if let Some(expected) = struct_ref.field_types.get(pos)
    && let Some(shape) = field_write_shape(struct_ref, pos)
    && (!require_evidence || shape.proves_dynamic_write())
  {
    return shape.validate_value(value).map_err(|error| {
      CalcitErr::use_str(
        CalcitErrKind::Type,
        format!(
          "{operation} field :{} expects type {}: {error}",
          struct_ref.fields[pos],
          expected.to_brief_string()
        ),
      )
    });
  }
  if require_evidence {
    let expected = struct_ref.field_types.get(pos);
    return match expected.and_then(|expected| scalar_field_write_evidence(value, expected)) {
      Some(true) => Ok(()),
      result => Err(CalcitErr::use_str(
        CalcitErrKind::Type,
        format!(
          "{operation} field :{} expects type {}: {}",
          struct_ref.fields[pos],
          expected.map_or_else(|| "unresolved".to_owned(), |expected| expected.to_brief_string()),
          if result.is_none() {
            "cannot validate this dynamic write; use a statically proved field update"
          } else {
            "assigned value does not satisfy the field contract"
          },
        ),
      )),
    };
  }
  if let Some(expected_type) = struct_ref.field_types.get(pos)
    && !matches!(expected_type.as_ref(), CalcitTypeAnnotation::Dynamic)
    && !value_matches_type_annotation(value, expected_type)
  {
    return CalcitErr::err_str(
      CalcitErrKind::Type,
      format!(
        "{operation} field `{}` expects type `{}`, but received `{}` ({})",
        struct_ref.fields.get(pos).map(|field| field.ref_str()).unwrap_or("?"),
        expected_type.to_brief_string(),
        brief_type_of_value(value),
        value.lisp_str()
      ),
    )
    .map(|_| ());
  }
  Ok(())
}

pub fn assoc(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  match (xs.first(), xs.get(1), xs.get(2)) {
    (Some(Calcit::Struct(struct_value @ CalcitStructValue { struct_ref, values })), Some(a), Some(b)) => match a {
      Calcit::Str(s) | Calcit::Symbol { sym: s, .. } => match struct_value.index_of(s) {
        Some(pos) => {
          check_dynamic_struct_field_write(struct_ref, pos, b, "&struct:assoc")?;
          let mut new_values = values.to_vec();
          b.clone_into(&mut new_values[pos]);
          Ok(Calcit::Struct(CalcitStructValue::from_values(struct_ref.to_owned(), new_values)))
        }
        None => CalcitErr::err_str(
          CalcitErrKind::Type,
          format!("&struct:assoc invalid field `{s}` for struct: {:?}", struct_ref.fields),
        ),
      },
      Calcit::Tag(s) => match struct_value.index_of(s.ref_str()) {
        Some(pos) => {
          check_dynamic_struct_field_write(struct_ref, pos, b, "&struct:assoc")?;
          let mut new_values = values.to_vec();
          b.clone_into(&mut new_values[pos]);
          Ok(Calcit::Struct(CalcitStructValue::from_values(struct_ref.to_owned(), new_values)))
        }
        None => CalcitErr::err_str(
          CalcitErrKind::Type,
          format!("&struct:assoc invalid field `{s}` for struct: {:?}", struct_ref.fields),
        ),
      },
      a => {
        let msg = format!(
          "&struct:assoc requires a field in string/tag, but received: {} for struct: {:?}",
          type_of(std::slice::from_ref(a))?.lisp_str(),
          struct_ref.fields
        );
        let hint = format_proc_examples_hint(&CalcitProc::NativeStructAssoc).unwrap_or_default();
        CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
      }
    },
    (Some(_), None, _) | (Some(_), Some(_), None) => {
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructAssoc).unwrap_or_default();
      CalcitErr::err_nodes_with_hint(CalcitErrKind::Arity, "&struct:assoc expected 3 arguments, but received:", xs, hint)
    }
    (Some(a), Some(_), Some(_)) => {
      let msg = format!(
        "&struct:assoc requires a struct value, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructAssoc).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
    (None, ..) => {
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructAssoc).unwrap_or_default();
      CalcitErr::err_nodes_with_hint(CalcitErrKind::Arity, "&struct:assoc expected 3 arguments, but received:", xs, hint)
    }
  }
}

pub fn extend_as(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 4 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&struct:extend-as expected 4 arguments, but received:", xs);
  }
  match (xs.first(), xs.get(1), xs.get(2), xs.get(3)) {
    (Some(Calcit::Struct(struct_value)), Some(n), Some(a), Some(new_value)) => match a {
      Calcit::Str(s) | Calcit::Symbol { sym: s, .. } => match struct_value.index_of(s) {
        Some(_pos) => CalcitErr::err_str(CalcitErrKind::Unexpected, format!("&struct:extend-as field `{s}` already existed")),
        None => match struct_value.extend_field(&EdnTag(s.to_owned()), n, new_value) {
          Ok(new_struct) => Ok(Calcit::Struct(new_struct)),
          Err(e) => Err(CalcitErr::use_str(CalcitErrKind::Unexpected, e)),
        },
      },
      Calcit::Tag(s) => match struct_value.index_of(s.ref_str()) {
        Some(_pos) => CalcitErr::err_str(CalcitErrKind::Unexpected, format!("&struct:extend-as field `{s}` already existed")),
        None => match struct_value.extend_field(s, n, new_value) {
          Ok(new_struct) => Ok(Calcit::Struct(new_struct)),
          Err(e) => Err(CalcitErr::use_str(CalcitErrKind::Unexpected, e)),
        },
      },
      a => {
        let msg = format!(
          "&struct:extend-as requires a field in string/tag, but received: {} for struct: {:?}",
          type_of(std::slice::from_ref(a))?.lisp_str(),
          struct_value.struct_ref.fields
        );
        let hint = format_proc_examples_hint(&CalcitProc::NativeStructExtendAs).unwrap_or_default();
        CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
      }
    },
    (Some(a), ..) => {
      let msg = format!(
        "&struct:extend-as requires a struct value, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructExtendAs).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
    (None, ..) => CalcitErr::err_nodes(CalcitErrKind::Arity, "&struct:extend-as expected 4 arguments, but received:", xs),
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::calcit::{CalcitGenericBound, CalcitTrait};

  fn dyn_fn_trait(name: &str, methods: &[&str]) -> CalcitTrait {
    CalcitTrait::new_runtime(
      EdnTag::new(name),
      methods.iter().map(|method| EdnTag::new(*method)).collect(),
      methods.iter().map(|_| Arc::new(CalcitTypeAnnotation::DynFn)).collect(),
    )
  }

  fn impl_pair(name: &str, value: Calcit) -> Calcit {
    Calcit::from(vec![Calcit::tag(name), value])
  }

  fn callable_proc() -> Calcit {
    Calcit::Proc(CalcitProc::NativeResetGenSymIndex)
  }

  #[test]
  fn type_def_constructors_require_tag_names_and_enum_variants() {
    let sym = |name: &str| Calcit::Symbol {
      sym: Arc::from(name),
      info: Arc::new(crate::calcit::CalcitSymbolInfo {
        at_ns: Arc::from("tests.structs"),
        at_def: Arc::from("test"),
      }),
      location: None,
    };

    // `&struct-def:new`, `&enum-def:new`, and `&union-def:new` declare `Fn Tag ...`
    // and macros emit `turn-tag name`; runtime must reject Symbol names consistently.
    let struct_err = new_struct(&[sym("Point")]).expect_err("Symbol name must be rejected by &struct-def:new");
    assert_eq!(struct_err.kind, CalcitErrKind::Type);
    assert!(struct_err.msg.contains("expects a tag name"), "unexpected: {struct_err}");
    assert!(new_struct(&[Calcit::tag("Point")]).is_ok());

    let enum_err =
      new_enum(&[sym("Color"), Calcit::from(vec![Calcit::tag("red")])]).expect_err("Symbol name must be rejected by &enum-def:new");
    assert_eq!(enum_err.kind, CalcitErrKind::Type);
    assert!(enum_err.msg.contains("expects a tag name"), "unexpected: {enum_err}");
    assert!(new_enum(&[Calcit::tag("Color"), Calcit::from(vec![Calcit::tag("red")])]).is_ok());

    // Passing generics metadata without any variant must still be rejected as an arity error.
    let generics = Calcit::from(vec![Calcit::Proc(CalcitProc::List), sym("T")]);
    let missing_variant_err =
      new_enum(&[Calcit::tag("Empty"), generics]).expect_err("generics without variants must be rejected by &enum-def:new");
    assert_eq!(missing_variant_err.kind, CalcitErrKind::Arity);
    assert!(
      missing_variant_err.msg.contains("at least one variant"),
      "unexpected: {missing_variant_err}"
    );

    let union_err = new_union(&[sym("Val"), sym("String"), sym("Number")]).expect_err("Symbol name must be rejected by &union-def:new");
    assert_eq!(union_err.kind, CalcitErrKind::Type);
    assert!(union_err.msg.contains("expects a tag name"), "unexpected: {union_err}");
    assert!(new_union(&[Calcit::tag("Val"), sym("String"), sym("Number")]).is_ok());
  }

  #[test]
  fn struct_fields_report_malformed_compact_types() {
    let field = |code: &str| {
      let type_form = crate::data::cirru::code_to_calcit(&cirru_parser::parse(code).unwrap()[0], "app.main", "main!", vec![]).unwrap();
      Calcit::from(vec![Calcit::tag("x"), type_form])
    };
    for code in ["quote $ List number", "quote $ list Number"] {
      let error = new_struct(&[Calcit::tag("Foo"), field(code)]).expect_err(code);
      assert_eq!(error.code(), Some("E_TYPE_EXPR_SYNTAX"), "unexpected error: {error}");
      assert!(error.location.is_some(), "{code}: error should carry the field location");
    }
    let Calcit::StructDef(def) = new_struct(&[Calcit::tag("Foo"), field("quote $ List Number")]).expect("compact field type") else {
      panic!("expected a struct definition");
    };
    assert!(
      matches!(def.field_types[0].as_ref(), CalcitTypeAnnotation::List(inner) if matches!(inner.as_ref(), CalcitTypeAnnotation::Number))
    );
  }

  #[test]
  fn struct_field_defaults_accept_only_matching_literals() {
    let code =
      |text: &str| crate::data::cirru::code_to_calcit(&cirru_parser::parse(text).unwrap()[0], "app.main", "main!", vec![]).unwrap();
    let field = |type_code: &str, default_code: &str| {
      Calcit::from(vec![
        Calcit::tag("x"),
        code(type_code),
        // `defstruct` passes the default form quoted.
        code(&format!("quote {default_code}")),
      ])
    };
    for (type_code, default_code, expected) in [
      ("quote Number", "8080", Calcit::Number(8080.0)),
      ("quote String", "|guest", Calcit::Str("guest".into())),
      ("quote Tag", ":read", Calcit::tag("read")),
      ("quote Bool", "false", Calcit::Bool(false)),
      ("quote $ List String", "([])", Calcit::from(vec![])),
      ("quote Dynamic", "({})", Calcit::Map(Default::default())),
    ] {
      let Calcit::StructDef(def) = new_struct(&[Calcit::tag("Foo"), field(type_code, default_code)]).expect(default_code) else {
        panic!("expected a struct definition");
      };
      assert_eq!(def.field_default(0), Some(&expected), "{default_code}");
    }
    for (type_code, default_code) in [("quote Number", "|x"), ("quote Number", "(+ 1 2)"), ("quote $ Option Number", "1")] {
      let error = new_struct(&[Calcit::tag("Foo"), field(type_code, default_code)]).expect_err(default_code);
      assert!(error.to_string().contains("invalid default"), "unexpected error: {error}");
    }
  }

  fn indexed_struct_fixture() -> Calcit {
    Calcit::Struct(CalcitStructValue::from_values(
      Arc::new(CalcitStructDef::from_fields(
        EdnTag::new("Point"),
        vec![EdnTag::new("x"), EdnTag::new("y")],
      )),
      vec![Calcit::Number(1.0), Calcit::Number(2.0)],
    ))
  }

  #[test]
  fn struct_origin_match_rejects_stale_data_schemas() {
    // Host values and hot reload can retain an owner while changing its schema;
    // ordinary Calcit constructors cannot manufacture that historical state.
    let mut definition =
      CalcitStructDef::from_fields(EdnTag::new("Point"), vec![EdnTag::new("x")]).with_definition_ref("tests.struct-origin", "Point");
    definition.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]);
    let value = Calcit::Struct(CalcitStructValue::from_values(
      Arc::new(definition.clone()),
      vec![Calcit::Number(1.0)],
    ));
    assert_eq!(
      matches(&[value.clone(), Calcit::StructDef(Arc::new(definition.clone()))]).unwrap(),
      Calcit::Bool(true)
    );
    let mut changed_type = definition.clone();
    changed_type.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]);
    let mut changed_layout = definition.clone();
    changed_layout.fields = Arc::new(vec![EdnTag::new("y")]);
    let mut changed_owner = definition.clone();
    changed_owner.definition_ref = Some(Arc::from("tests.other/Point"));
    for stale in [changed_type, changed_layout, changed_owner] {
      assert_eq!(
        matches(&[value.clone(), Calcit::StructDef(Arc::new(stale))]).unwrap(),
        Calcit::Bool(false)
      );
    }
    let Calcit::Impl(marker) = new_impl(&[Calcit::Trait(Arc::new(dyn_fn_trait("OriginMarker", &[])))]).unwrap() else {
      panic!("marker must be an impl");
    };
    let mut decorated = definition.clone();
    decorated.impls.push(marker);
    assert_eq!(
      matches(&[value.clone(), Calcit::StructDef(Arc::new(decorated))]).unwrap(),
      Calcit::Bool(true)
    );
    let mut ownerless = definition.clone();
    ownerless.definition_ref = None;
    let unbound_value = Calcit::Struct(CalcitStructValue::from_values(
      Arc::new(ownerless.clone()),
      vec![Calcit::Number(1.0)],
    ));
    assert_eq!(
      matches(&[unbound_value, Calcit::StructDef(Arc::new(definition))]).unwrap(),
      Calcit::Bool(false)
    );
    assert_eq!(
      matches(&[value, Calcit::StructDef(Arc::new(ownerless))]).unwrap(),
      Calcit::Bool(true)
    );
  }

  #[test]
  fn required_recursive_field_returns_a_type_error_without_recursing() {
    let struct_def = CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: None,
      name: EdnTag::new("RequiredNode"),
      fields: Arc::new(vec![EdnTag::new("next")]),
      declaration_fields: None,
      field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from("RequiredNode"),
        Arc::new(vec![]),
      ))]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    };

    let err = call_struct(&[Calcit::StructDef(Arc::new(struct_def)), Calcit::tag("next"), Calcit::Nil])
      .expect_err("a required recursive field must reject nil instead of recursing");

    assert!(err.msg.contains("expects type `'RequiredNode`"), "unexpected error: {err:?}");
  }

  #[test]
  fn struct_field_validation_expands_schema_aliases() {
    use crate::program::{PROGRAM_CODE_DATA, ProgramDefEntry, ProgramFileData, lock_program_test_state};

    let _guard = lock_program_test_state();
    PROGRAM_CODE_DATA.write().expect("seed Items alias").insert(
      Arc::from("tests.struct-alias"),
      ProgramFileData {
        import_map: HashMap::new(),
        defs: HashMap::from([(
          Arc::from("Items"),
          ProgramDefEntry {
            tags: Default::default(),
            code: Calcit::Unit,
            schema: Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number))),
            doc: Arc::from(""),
            examples: vec![],
            ffi: None,
          },
        )]),
      },
    );
    let box_def = CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: Some(Arc::from("tests.struct-alias/Box")),
      name: EdnTag::new("Box"),
      fields: Arc::new(vec![EdnTag::new("items")]),
      declaration_fields: None,
      field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from("tests.struct-alias/Items"),
        Arc::new(vec![]),
      ))]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    };

    let result = call_struct(&[
      Calcit::StructDef(Arc::new(box_def)),
      Calcit::tag("items"),
      Calcit::List(Arc::new(CalcitList::default())),
    ])
    .expect("a List value should satisfy its schema alias in a Struct field");
    assert!(matches!(result, Calcit::Struct(_)));
  }

  #[test]
  fn struct_get_rejects_missing_fields_instead_of_returning_nil() {
    let struct_value = indexed_struct_fixture();
    let err = get(&[struct_value, Calcit::tag("missing")]).expect_err("missing struct field must not become nil");

    assert_eq!(err.kind, CalcitErrKind::Type);
    assert!(err.msg.contains("does not define field `:missing`"), "unexpected error: {err:?}");
  }

  #[test]
  fn indexed_struct_updates_reject_stale_field_tags() {
    let struct_value = indexed_struct_fixture();
    let assoc_error = struct_assoc_at(&[struct_value.clone(), Calcit::Number(0.0), Calcit::tag("y"), Calcit::Number(3.0)])
      .expect_err("stale assoc tag must fail");
    assert!(assoc_error.msg.contains("expects field `:x`"));

    let with_error = struct_with_at(&[struct_value, Calcit::Number(1.0), Calcit::tag("x"), Calcit::Number(3.0)])
      .expect_err("stale with tag must fail");
    assert!(with_error.msg.contains("expects field `:y`"));
  }

  #[test]
  fn indexed_struct_reads_validate_indices_and_field_tags() {
    let struct_value = indexed_struct_fixture();
    let stale = struct_nth(&[struct_value.clone(), Calcit::Number(0.0), Calcit::tag("y")]).expect_err("stale read tag must fail");
    assert!(stale.msg.contains("expects field `:x`"));

    let invalid =
      struct_nth(&[struct_value.clone(), Calcit::Number(0.5), Calcit::tag("x")]).expect_err("fractional read index must fail");
    assert!(invalid.msg.contains("non-negative integer index"));

    assert_eq!(
      struct_nth(&[struct_value, Calcit::Number(1.0), Calcit::tag("y")]).expect("matching index/tag read"),
      Calcit::Number(2.0)
    );
  }

  #[test]
  fn indexed_struct_updates_validate_indices_and_apply_matching_tags() {
    let struct_value = indexed_struct_fixture();
    let invalid_index = struct_assoc_at(&[struct_value.clone(), Calcit::Number(-1.0), Calcit::tag("x"), Calcit::Number(3.0)])
      .expect_err("negative index must fail");
    assert!(invalid_index.msg.contains("non-negative integer index"));

    let updated =
      struct_assoc_at(&[struct_value, Calcit::Number(0.0), Calcit::tag("x"), Calcit::Number(3.0)]).expect("matching index/tag update");
    let Calcit::Struct(updated) = updated else {
      panic!("updated value must remain a struct");
    };
    assert_eq!(updated.values.as_ref(), &[Calcit::Number(3.0), Calcit::Number(2.0)]);
  }

  #[test]
  fn nominal_impl_requires_the_exact_trait_method_set() {
    let trait_def = Arc::new(dyn_fn_trait("Renderable", &["render", "debug"]));
    let missing =
      new_impl(&[Calcit::Trait(trait_def.clone()), impl_pair("render", callable_proc())]).expect_err("missing trait method must fail");
    assert!(missing.msg.contains("missing methods") && missing.msg.contains("debug"));

    let unexpected = new_impl(&[
      Calcit::Trait(trait_def),
      impl_pair("render", callable_proc()),
      impl_pair("debug", callable_proc()),
      impl_pair("extra", callable_proc()),
    ])
    .expect_err("unexpected trait method must fail");
    assert!(unexpected.msg.contains("not declared") && unexpected.msg.contains("extra"));
  }

  #[test]
  fn nominal_impl_rejects_non_callable_method_values() {
    let err = new_impl(&[
      Calcit::Trait(Arc::new(dyn_fn_trait("Renderable", &["render"]))),
      impl_pair("render", Calcit::Nil),
    ])
    .expect_err("non-callable trait method must fail");

    assert!(err.msg.contains("expects trait method .render to be a function"));
  }

  #[test]
  fn nominal_impl_checks_available_method_signatures() {
    let trait_def = Arc::new(CalcitTrait::new_runtime(
      EdnTag::new("Renderable"),
      vec![EdnTag::new("render")],
      vec![Arc::new(CalcitTypeAnnotation::from_function_parts(
        vec![Arc::new(CalcitTypeAnnotation::Number)],
        crate::calcit::DYNAMIC_TYPE.clone(),
      ))],
    ));
    let err =
      new_impl(&[Calcit::Trait(trait_def), impl_pair("render", callable_proc())]).expect_err("wrong callable signature must fail");

    assert!(err.msg.contains("does not match trait Renderable signature"));
  }

  #[test]
  fn inherent_method_bag_can_be_promoted_to_a_nominal_impl() {
    let method_bag = new_impl(&[Calcit::tag("legacy-methods"), impl_pair("render", callable_proc())]).expect("originless method bag");
    let trait_def = Arc::new(dyn_fn_trait("Renderable", &["render"]));
    let promoted = new_impl(&[Calcit::Trait(trait_def.clone()), method_bag]).expect("promoted nominal impl");
    let Calcit::Impl(promoted) = promoted else {
      panic!("expected impl value");
    };

    assert!(promoted.implements_trait(&trait_def));
    assert!(!promoted.is_inherent());
    assert!(promoted.get("render").is_some());
  }

  fn shown_box_struct(show_trait: Arc<CalcitTrait>) -> Arc<CalcitStructDef> {
    Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: None,
      name: EdnTag::new("ShownBox"),
      fields: Arc::new(vec![EdnTag::new("value")]),
      declaration_fields: None,
      field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))]),
      generics: Arc::new(vec![Arc::from("T")]),
      where_bounds: Arc::new(vec![CalcitGenericBound {
        name: Arc::from("T"),
        traits: Arc::new(vec![show_trait]),
      }]),
      impls: vec![],
    })
  }

  fn value_with_trait(trait_def: Arc<CalcitTrait>) -> Calcit {
    let mut struct_def = CalcitStructDef::from_fields(EdnTag::new("ShownValue"), vec![]);
    struct_def.impls.push(Arc::new(CalcitImpl {
      name: trait_def.name.clone(),
      origin: Some(trait_def),
      fields: Arc::new(vec![]),
      values: Arc::new(vec![]),
      associated_types: Arc::new(vec![]),
    }));
    Calcit::Struct(CalcitStructValue::from_values(Arc::new(struct_def), vec![]))
  }

  #[test]
  fn generic_struct_where_bounds_accept_nominal_trait_values() {
    let show_trait = Arc::new(CalcitTrait::new(EdnTag::new("Renderable"), vec![], vec![]));
    let result = call_struct(&[
      Calcit::StructDef(shown_box_struct(show_trait.clone())),
      Calcit::tag("value"),
      value_with_trait(show_trait),
    ]);

    assert!(result.is_ok(), "expected shown box creation to pass: {result:?}");
  }

  #[test]
  fn generic_struct_where_bounds_reject_missing_nominal_trait() {
    let show_trait = Arc::new(CalcitTrait::new(EdnTag::new("Renderable"), vec![], vec![]));
    let err = call_struct(&[
      Calcit::StructDef(shown_box_struct(show_trait)),
      Calcit::tag("value"),
      Calcit::Proc(CalcitProc::NativeResetGenSymIndex),
    ])
    .expect_err("expected shown box creation to fail on non-Show payload");

    assert!(
      err.msg.contains("does not satisfy `trait Renderable`") || err.msg.contains("does not satisfy `Renderable`"),
      "unexpected error: {err:?}"
    );
  }

  #[test]
  fn try_turn_map_extracts_owned_and_wire_structs_and_returns_none_for_non_structs() {
    use crate::calcit::{CORE_NS, CalcitEnumDef};
    use crate::program::{PROGRAM_CODE_DATA, ProgramDefEntry, ProgramFileData, lock_program_test_state};

    let _guard = lock_program_test_state();
    let option_prototype = CalcitStructValue {
      struct_ref: Arc::new(CalcitStructDef {
        field_defaults: Default::default(),
        definition_ref: None,
        name: EdnTag::new("Option"),
        fields: Arc::new(vec![EdnTag::new("none"), EdnTag::new("some")]),
        declaration_fields: None,
        field_types: Arc::new(vec![
          Arc::new(CalcitTypeAnnotation::Dynamic),
          Arc::new(CalcitTypeAnnotation::Dynamic),
        ]),
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        impls: vec![],
      }),
      values: Arc::from([
        Calcit::List(Arc::new(CalcitList::default())),
        Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::Number(0.0)]))),
      ]),
    };
    let option_enum = Arc::new(CalcitEnumDef::from_struct(option_prototype).expect("option enum"));
    let prev_core = {
      let mut prgm = PROGRAM_CODE_DATA.write().expect("seed Option enum");
      let prev = prgm.get(CORE_NS).cloned();
      let entry = prgm.entry(Arc::from(CORE_NS)).or_insert_with(|| ProgramFileData {
        import_map: HashMap::new(),
        defs: HashMap::new(),
      });
      entry.defs.entry(Arc::from("Option")).or_insert(ProgramDefEntry {
        tags: Default::default(),
        code: Calcit::EnumDef(option_enum.clone()),
        schema: crate::calcit::DYNAMIC_TYPE.clone(),
        doc: Arc::from(""),
        examples: vec![],
        ffi: None,
      });
      prev
    };

    let wire_struct = Calcit::Struct(CalcitStructValue::from_values(
      Arc::new(CalcitStructDef::from_fields(
        EdnTag::new("FswatchEvent"),
        vec![EdnTag::new("kind"), EdnTag::new("path")],
      )),
      vec![Calcit::tag("modify"), Calcit::new_str("/tmp/demo")],
    ));
    let nominal_struct = Calcit::Struct(CalcitStructValue::from_values(
      Arc::new(CalcitStructDef {
        field_defaults: Default::default(),
        definition_ref: Some(Arc::from("demo.fs/FswatchEvent")),
        name: EdnTag::new("FswatchEvent"),
        fields: Arc::new(vec![EdnTag::new("kind"), EdnTag::new("path")]),
        declaration_fields: None,
        field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::Tag), Arc::new(CalcitTypeAnnotation::String)]),
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        impls: vec![],
      }),
      vec![Calcit::tag("modify"), Calcit::new_str("/tmp/demo")],
    ));

    let expected_map = rpds::HashTrieMap::new_sync()
      .insert(Calcit::tag("kind"), Calcit::tag("modify"))
      .insert(Calcit::tag("path"), Calcit::new_str("/tmp/demo"));

    for value in [nominal_struct, wire_struct] {
      let extracted = try_turn_map(&[value]).expect("struct value returns Option :some");
      let Calcit::Enum(enum_val) = extracted else {
        panic!("expected Option enum");
      };
      assert_eq!(*enum_val.tag, Calcit::tag("some"));
      assert_eq!(enum_val.extra.as_ref(), &[Calcit::Map(expected_map.clone())]);
    }

    let sample_enum = Calcit::Enum(crate::calcit::CalcitEnumValue::new(
      Arc::new(Calcit::tag("none")),
      vec![],
      Some(option_enum),
    ));
    for non_struct in [
      Calcit::Map(expected_map),
      Calcit::new_str("str"),
      Calcit::Number(1.0),
      Calcit::Nil,
      Calcit::from(vec![]),
      sample_enum,
    ] {
      let extracted = try_turn_map(&[non_struct]).expect("non-struct returns Option :none");
      let Calcit::Enum(enum_val) = extracted else {
        panic!("expected Option enum");
      };
      assert_eq!(*enum_val.tag, Calcit::tag("none"));
      assert!(enum_val.extra.is_empty());
    }

    let empty_err = try_turn_map(&[]).expect_err("0 args must fail with arity error");
    assert_eq!(empty_err.kind, CalcitErrKind::Arity);
    let extra_err = try_turn_map(&[Calcit::Nil, Calcit::Nil]).expect_err("2 args must fail with arity error");
    assert_eq!(extra_err.kind, CalcitErrKind::Arity);

    let mut prgm = PROGRAM_CODE_DATA.write().expect("restore core state");
    if let Some(prev) = prev_core {
      prgm.insert(Arc::from(CORE_NS), prev);
    } else {
      prgm.remove(CORE_NS);
    }
  }
}
