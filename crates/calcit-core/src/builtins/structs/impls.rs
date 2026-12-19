use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::builtins::meta::type_of;
use crate::calcit::CORE_NS;
use crate::calcit::{
  Calcit, CalcitErr, CalcitErrKind, CalcitImpl, CalcitProc, CalcitSyntax, CalcitTypeAnnotation, format_proc_examples_hint,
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
    CalcitTypeAnnotation::Nullable(inner) => Arc::new(CalcitTypeAnnotation::Nullable(substitute_self_assoc_types(inner, bindings))),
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
    error.code = Some(String::from("E_INVALID_TRAIT_SCHEMA"));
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
    error.code = Some(String::from("E_INVALID_TRAIT_SCHEMA"));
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
      error.code = Some(String::from("E_INVALID_TRAIT_SCHEMA"));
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
