use super::super::*;

impl CalcitTypeAnnotation {
  pub(in crate::calcit::type_annotation) fn is_hint_fn_form(list: &CalcitList) -> bool {
    match list.first() {
      Some(Calcit::Syntax(CalcitSyntax::HintFn, _)) => true,
      Some(Calcit::Symbol { sym, .. }) if CalcitSyntax::is_fn_type_head(sym.as_ref()) => true,
      _ => false,
    }
  }

  /// If `form` is a `hint-fn` expression, return its argument items (everything after the head).
  pub(in crate::calcit::type_annotation) fn get_hint_fn_items(form: &Calcit) -> Option<&CalcitList> {
    let Calcit::List(list) = form else { return None };
    if !Self::is_hint_fn_form(list) {
      return None;
    }
    Some(list)
  }

  /// Only a one-argument hint describes the enclosing function. A targeted
  /// local hint must not replace the enclosing function's contract.
  pub(in crate::calcit::type_annotation) fn get_surrounding_hint_fn_items(form: &Calcit) -> Option<&CalcitList> {
    Self::get_hint_fn_items(form).filter(|items| items.len() == 2)
  }

  pub(in crate::calcit::type_annotation) fn schema_key_name(form: &Calcit) -> Option<&str> {
    match form {
      Calcit::Tag(tag) => {
        let raw = tag.ref_str();
        Some(raw.strip_prefix(':').unwrap_or(raw))
      }
      Calcit::Symbol { sym, .. } => {
        let raw = sym.as_ref();
        Some(raw.strip_prefix(':').unwrap_or(raw))
      }
      Calcit::Str(text) => {
        let raw = text.as_ref();
        Some(raw.strip_prefix(':').unwrap_or(raw))
      }
      _ => None,
    }
  }

  pub(crate) fn schema_key_matches(form: &Calcit, key: &str) -> bool {
    matches!(Self::schema_key_name(form), Some(name) if name == key)
  }

  pub(in crate::calcit::type_annotation) fn is_schema_map_literal_head(form: &Calcit) -> bool {
    match form {
      Calcit::Symbol { sym, .. } if sym.as_ref() == "{}" => true,
      Calcit::Proc(CalcitProc::NativeMap) => true,
      Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == CORE_NS && def.as_ref() == "{}" => true,
      _ => false,
    }
  }

  pub(in crate::calcit::type_annotation) fn extract_schema_value_single<'a>(form: &'a Calcit, key: &str) -> Option<&'a Calcit> {
    match form {
      Calcit::Map(xs) => {
        for (entry_key, value) in xs {
          if Self::schema_key_matches(entry_key, key) {
            return Some(value);
          }
        }
        None
      }
      Calcit::List(xs) => {
        if !matches!(xs.first(), Some(head) if Self::is_schema_map_literal_head(head)) {
          return None;
        }

        for entry in xs.iter().skip(1) {
          let Calcit::List(pair) = entry else {
            continue;
          };
          if pair.len() < 2 {
            continue;
          }
          let Some(entry_key) = pair.get(0) else {
            continue;
          };
          let Some(value) = pair.get(1) else {
            continue;
          };
          if Self::schema_key_matches(entry_key, key) {
            return Some(value);
          }
        }
        None
      }
      _ => None,
    }
  }

  pub(in crate::calcit::type_annotation) fn collect_fn_schema_fields<'a>(form: &'a Calcit) -> FnSchemaFields<'a> {
    let mut fields = FnSchemaFields::default();

    let mut visit_pair = |key: &'a Calcit, value: &'a Calcit| {
      let Some(key_name) = Self::schema_key_name(key) else {
        return;
      };
      match key_name {
        "generics" => {
          fields.has_any = true;
          if fields.generics.is_none() {
            fields.generics = Some(value);
          }
        }
        "where" => {
          fields.has_any = true;
          if fields.where_clause.is_none() {
            fields.where_clause = Some(value);
          }
        }
        "args" => {
          fields.has_any = true;
          if fields.args.is_none() {
            fields.args = Some(value);
          }
        }
        "return" => {
          fields.has_any = true;
          if fields.returns.is_none() {
            fields.returns = Some(value);
          }
        }
        "rest" => {
          fields.has_any = true;
          if fields.rest.is_none() {
            fields.rest = Some(value);
          }
        }
        "kind" => {
          fields.has_any = true;
          if fields.kind.is_none() {
            fields.kind = Some(value);
          }
        }
        "features" => {
          fields.has_any = true;
          if fields.features.is_none() {
            fields.features = Some(value);
          }
        }
        "async" => {
          fields.has_any = true;
          if fields.async_invocation.is_none() {
            fields.async_invocation = Some(value);
          }
        }
        "open" => {
          fields.has_any = true;
          if fields.open.is_none() {
            fields.open = Some(value);
          }
        }
        "guard" => {
          fields.has_any = true;
          if fields.guard.is_none() {
            fields.guard = Some(value);
          }
        }
        "cases" => {
          fields.has_any = true;
          if fields.cases.is_none() {
            fields.cases = Some(value);
          }
        }
        _ => {}
      }
    };

    match form {
      Calcit::Map(xs) => {
        for (key, value) in xs {
          visit_pair(key, value);
        }
      }
      Calcit::List(xs) => {
        if !matches!(xs.first(), Some(head) if Self::is_schema_map_literal_head(head)) {
          return FnSchemaFields::default();
        }
        for entry in xs.iter().skip(1) {
          let Calcit::List(pair) = entry else {
            continue;
          };
          let Some(key) = pair.get(0) else {
            continue;
          };
          let Some(value) = pair.get(1) else {
            continue;
          };
          visit_pair(key, value);
        }
      }
      _ => return FnSchemaFields::default(),
    }

    fields
  }

  pub fn extract_return_type_from_hint_form(form: &Calcit) -> Option<Arc<CalcitTypeAnnotation>> {
    if let Some(signature) = Self::checked_hint_signature_field(form, "return") {
      return Some(signature.return_type.clone());
    }
    let generics = Self::extract_generics_from_hint_form(form).unwrap_or_default();
    let items = Self::get_surrounding_hint_fn_items(form)?;
    for item in items.iter().skip(1) {
      if let Some(type_expr) = Self::extract_schema_value_single(item, "return") {
        return Some(CalcitTypeAnnotation::parse_type_annotation_form_with_generics(
          type_expr,
          generics.as_slice(),
        ));
      }
      if let Some(signature) = Self::resolve_fn_type_alias_from_hint_payload(item, generics.as_slice(), true) {
        return Some(signature.return_type.clone());
      }
    }
    None
  }

  pub fn extract_generics_from_hint_form(form: &Calcit) -> Option<Vec<Arc<str>>> {
    if let Some(signature) = Self::checked_hint_signature_field(form, "generics") {
      return Some(signature.generics.as_ref().clone());
    }
    let items = Self::get_surrounding_hint_fn_items(form)?;
    for item in items.iter().skip(1) {
      if let Some(value) = Self::extract_schema_value_single(item, "generics")
        && let Some(vars) = Self::parse_generics_list(value)
      {
        return Some(vars);
      }
      if let Some(signature) = Self::resolve_fn_type_alias_from_hint_payload(item, &[], true)
        && !signature.generics.is_empty()
      {
        return Some(signature.generics.as_ref().clone());
      }
    }
    None
  }

  /// Extract the element type declared by `:rest` from a schema hint-fn form.
  pub fn extract_rest_type_from_hint_form(form: &Calcit) -> Option<Arc<CalcitTypeAnnotation>> {
    if let Some(signature) = Self::checked_hint_signature(form) {
      return signature.rest_type.clone();
    }
    let generics = Self::extract_generics_from_hint_form(form).unwrap_or_default();
    let items = Self::get_surrounding_hint_fn_items(form)?;
    for item in items.iter().skip(1) {
      if let Some(type_expr) = Self::extract_schema_value_single(item, "rest") {
        return Some(CalcitTypeAnnotation::parse_type_annotation_form_with_generics(
          type_expr,
          generics.as_slice(),
        ));
      }
      if let Some(signature) = Self::resolve_fn_type_alias_from_hint_payload(item, generics.as_slice(), true) {
        return signature.rest_type.clone();
      }
    }
    None
  }

  /// Check if the given Calcit value is the `[]` list constructor head.
  pub(in crate::calcit::type_annotation) fn is_args_list_head(form: &Calcit) -> bool {
    match form {
      Calcit::Symbol { sym, .. } => sym.as_ref() == "[]",
      Calcit::Proc(CalcitProc::List) => true,
      Calcit::Import(CalcitImport { ns, def, .. }) => ns.as_ref() == CORE_NS && def.as_ref() == "[]",
      _ => false,
    }
  }

  /// Parse a schema `:args` value into a positional vec of type annotations.
  ///
  /// The `:args` form looks like `([] :type1 :type2 ...)` where `[]` is the list constructor head.
  pub(in crate::calcit::type_annotation) fn parse_schema_args_types(
    form: &Calcit,
    count: usize,
    generics: &[Arc<str>],
  ) -> Vec<Arc<CalcitTypeAnnotation>> {
    let mut result = vec![DYNAMIC_TYPE.clone(); count];

    let Calcit::List(xs) = form else {
      return result;
    };

    // Skip the `[]` list constructor head if present
    let start = if xs.first().map(Self::is_args_list_head).unwrap_or(false) {
      1
    } else {
      0
    };

    for (idx, type_form) in xs.iter().skip(start).enumerate() {
      if idx >= count {
        break;
      }
      result[idx] = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(type_form, generics);
    }
    result
  }

  pub(in crate::calcit::type_annotation) fn parse_schema_args_list(
    form: &Calcit,
    generics: &[Arc<str>],
    strict_named_refs: bool,
  ) -> Vec<Arc<CalcitTypeAnnotation>> {
    let Calcit::List(xs) = form else {
      return vec![];
    };

    let start = if xs.first().map(Self::is_args_list_head).unwrap_or(false) {
      1
    } else {
      0
    };

    xs.iter()
      .skip(start)
      .map(|item| Self::parse_type_annotation_form_inner(item, generics, strict_named_refs))
      .collect()
  }

  pub(in crate::calcit::type_annotation) fn parse_schema_cases_list(
    form: &Calcit,
    generics: &[Arc<str>],
    strict_named_refs: bool,
  ) -> Vec<Arc<CalcitFnTypeAnnotation>> {
    let Calcit::List(xs) = form else {
      return vec![];
    };
    let start = if xs.first().map(Self::is_args_list_head).unwrap_or(false) {
      1
    } else {
      0
    };
    xs.iter()
      .skip(start)
      .filter_map(
        |item| match Self::parse_type_annotation_form_inner(item, generics, strict_named_refs).as_ref() {
          CalcitTypeAnnotation::Fn(signature) => Some(signature.clone()),
          _ => None,
        },
      )
      .collect()
  }
}
