use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::builtins::meta::type_of;
use crate::calcit::CORE_NS;
use crate::calcit::type_annotation::dedup_generic_names;
use crate::calcit::{
  Calcit, CalcitEnumDef, CalcitErr, CalcitErrKind, CalcitImpl, CalcitImport, CalcitList, CalcitProc, CalcitStructDef,
  CalcitStructValue, CalcitSyntax, CalcitTypeAnnotation, format_proc_examples_hint,
};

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
              "E_SYNTAX",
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
