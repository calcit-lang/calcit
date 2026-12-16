use super::*;

impl CalcitTypeAnnotation {
  pub(super) fn is_hint_fn_form(list: &CalcitList) -> bool {
    match list.first() {
      Some(Calcit::Syntax(CalcitSyntax::HintFn, _)) => true,
      Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "hint-fn" => true,
      _ => false,
    }
  }

  /// If `form` is a `hint-fn` expression, return its argument items (everything after the head).
  pub(super) fn get_hint_fn_items(form: &Calcit) -> Option<&CalcitList> {
    let Calcit::List(list) = form else { return None };
    if !Self::is_hint_fn_form(list) {
      return None;
    }
    Some(list)
  }

  /// Only a one-argument hint describes the enclosing function. A targeted
  /// local hint must not replace the enclosing function's contract.
  pub(super) fn get_surrounding_hint_fn_items(form: &Calcit) -> Option<&CalcitList> {
    Self::get_hint_fn_items(form).filter(|items| items.len() == 2)
  }

  pub(super) fn schema_key_name(form: &Calcit) -> Option<&str> {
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

  pub(super) fn is_schema_map_literal_head(form: &Calcit) -> bool {
    match form {
      Calcit::Symbol { sym, .. } if sym.as_ref() == "{}" => true,
      Calcit::Proc(CalcitProc::NativeMap) => true,
      Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == CORE_NS && def.as_ref() == "{}" => true,
      _ => false,
    }
  }

  pub(super) fn extract_schema_value_single<'a>(form: &'a Calcit, key: &str) -> Option<&'a Calcit> {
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

  pub(super) fn collect_fn_schema_fields<'a>(form: &'a Calcit) -> FnSchemaFields<'a> {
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
  pub(super) fn is_args_list_head(form: &Calcit) -> bool {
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
  pub(super) fn parse_schema_args_types(form: &Calcit, count: usize, generics: &[Arc<str>]) -> Vec<Arc<CalcitTypeAnnotation>> {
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

  pub(super) fn parse_schema_args_list(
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

  pub(super) fn parse_schema_cases_list(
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

  pub(super) fn parse_where_bound_name(form: &Calcit, generics: &[Arc<str>]) -> Option<Arc<str>> {
    let name = match form {
      Calcit::Symbol { sym, .. } => Arc::from(sym.trim_start_matches('\'')),
      Calcit::Str(text) => Arc::from(text.trim_start_matches(['\'', ':'])),
      _ => Self::parse_type_var_form(form)?,
    };

    Self::generic_in_scope(generics, name.as_ref())
  }

  pub(super) fn trait_bound_with_source_ref(form: &Calcit, trait_def: &Arc<CalcitTrait>) -> Arc<CalcitTrait> {
    if trait_def.definition_ref.is_some() {
      return trait_def.clone();
    }
    let Some(source_name) = Self::extract_type_ref_name(form) else {
      return trait_def.clone();
    };
    let Some((ns, def)) = source_name.rsplit_once('/') else {
      return trait_def.clone();
    };
    if def != trait_def.name.ref_str() {
      return trait_def.clone();
    }
    Arc::new(trait_def.as_ref().clone().with_definition_ref(ns, def))
  }

  pub(super) fn parse_trait_bounds_value(form: &Calcit, generics: &[Arc<str>]) -> Option<Vec<Arc<CalcitTrait>>> {
    // Macro expansion turns a quoted name into a quote expression. It denotes
    // one bound, not a list of bounds whose first member is the quote syntax.
    if let Calcit::List(items) = form
      && Self::parse_type_var_form(form).is_none()
    {
      let start = if items.first().map(Self::is_args_list_head).unwrap_or(false) {
        1
      } else {
        0
      };
      let mut traits: Vec<Arc<CalcitTrait>> = vec![];
      for item in items.iter().skip(start) {
        let parsed = Self::parse_type_annotation_form_inner(item, generics, true);
        match parsed.as_ref() {
          CalcitTypeAnnotation::Trait(trait_def) => traits.push(Self::trait_bound_with_source_ref(item, trait_def)),
          CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() => traits.push(Arc::new(CalcitTrait::new_reference(name))),
          _ => return None,
        }
      }
      if !traits.is_empty() {
        return Some(traits);
      }
    }

    match Self::parse_type_annotation_form_inner(form, generics, true).as_ref() {
      CalcitTypeAnnotation::Trait(trait_def) => Some(vec![Self::trait_bound_with_source_ref(form, trait_def)]),
      CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() => Some(vec![Arc::new(CalcitTrait::new_reference(name))]),
      _ => None,
    }
  }

  pub(crate) fn parse_where_bounds_form(form: &Calcit, generics: &[Arc<str>], _strict_named_refs: bool) -> Vec<CalcitGenericBound> {
    let mut bounds: Vec<CalcitGenericBound> = vec![];

    let mut visit_pair = |key: &Calcit, value: &Calcit| {
      let Some(name) = Self::parse_where_bound_name(key, generics) else {
        return;
      };
      let Some(traits) = Self::parse_trait_bounds_value(value, generics) else {
        return;
      };
      if traits.is_empty() {
        return;
      }
      bounds.push(CalcitGenericBound {
        name,
        traits: Arc::new(traits),
      });
    };

    match form {
      Calcit::Map(xs) => {
        for (key, value) in xs {
          visit_pair(key, value);
        }
      }
      Calcit::List(xs) => {
        if !matches!(xs.first(), Some(head) if Self::is_schema_map_literal_head(head)) {
          return vec![];
        }
        for entry in xs.iter().skip(1) {
          let Calcit::List(pair) = entry else {
            continue;
          };
          let (Some(key), Some(value)) = (pair.get(0), pair.get(1)) else {
            continue;
          };
          visit_pair(key, value);
        }
      }
      _ => return vec![],
    }

    bounds.sort_by(|a, b| a.name.cmp(&b.name));
    bounds
  }

  pub(super) fn parse_where_bounds_from_edn(form: &Edn, generics: &[Arc<str>]) -> Option<Vec<CalcitGenericBound>> {
    let Edn::Map(map) = form else {
      return None;
    };

    let parse_trait_from_edn = |value: &Edn| -> Option<Arc<CalcitTrait>> {
      match value {
        Edn::Symbol(sym) if !Self::generics_contains(generics, sym.as_ref()) => {
          Some(Arc::new(CalcitTrait::new_reference(sym.trim_start_matches('\''))))
        }
        Edn::Tag(tag) => Some(Arc::new(CalcitTrait::new(EdnTag::new(tag.ref_str()), vec![], vec![]))),
        _ => {
          let parsed = Self::parse_type_annotation_form_inner(&Self::edn_type_to_calcit(value), generics, true);
          match parsed.as_ref() {
            CalcitTypeAnnotation::Trait(trait_def) => Some(trait_def.clone()),
            _ => None,
          }
        }
      }
    };

    let mut bounds: Vec<CalcitGenericBound> = vec![];
    for (key, value) in &map.0 {
      let name = match key {
        Edn::Symbol(sym) => {
          let trimmed = sym.trim_start_matches('\'');
          if Self::generics_contains(generics, trimmed) {
            Arc::from(trimmed)
          } else {
            continue;
          }
        }
        _ => continue,
      };

      let traits = match value {
        Edn::List(xs) => {
          let mut traits: Vec<Arc<CalcitTrait>> = vec![];
          for item in &xs.0 {
            let trait_def = parse_trait_from_edn(item)?;
            traits.push(trait_def);
          }
          traits
        }
        _ => {
          let trait_def = parse_trait_from_edn(value)?;
          vec![trait_def]
        }
      };

      if traits.is_empty() {
        continue;
      }

      bounds.push(CalcitGenericBound {
        name,
        traits: Arc::new(traits),
      });
    }

    bounds.sort_by(|a, b| a.name.cmp(&b.name));
    Some(bounds)
  }

  pub fn extract_where_bounds_from_hint_form(form: &Calcit) -> Option<Vec<CalcitGenericBound>> {
    if let Some(signature) = Self::checked_hint_signature_field(form, "where") {
      return (!signature.where_bounds.is_empty()).then(|| signature.where_bounds.as_ref().clone());
    }
    let generics = Self::extract_generics_from_hint_form(form).unwrap_or_default();
    let items = Self::get_surrounding_hint_fn_items(form)?;
    for item in items.iter().skip(1) {
      if let Some(where_form) = Self::extract_schema_value_single(item, "where") {
        let bounds = Self::parse_where_bounds_form(where_form, generics.as_slice(), true);
        return if bounds.is_empty() { None } else { Some(bounds) };
      }
      if let Some(signature) = Self::resolve_fn_type_alias_from_hint_payload(item, generics.as_slice(), true) {
        return (!signature.where_bounds.is_empty()).then(|| signature.where_bounds.as_ref().clone());
      }
    }
    None
  }

  pub(super) fn collect_malformed_fn_schema_values(form: &Calcit) -> Vec<&Calcit> {
    match form {
      Calcit::Map(xs) => xs
        .iter()
        .filter_map(|(key, value)| if matches!(key, Calcit::Nil) { Some(value) } else { None })
        .collect(),
      Calcit::List(xs) if matches!(xs.first(), Some(head) if Self::is_schema_map_literal_head(head)) => xs
        .iter()
        .skip(1)
        .filter_map(|entry| {
          let Calcit::List(pair) = entry else {
            return None;
          };
          match (pair.get(0), pair.get(1)) {
            (Some(Calcit::Nil), Some(value)) => Some(value),
            _ => None,
          }
        })
        .collect(),
      _ => vec![],
    }
  }

  pub(super) fn infer_malformed_fn_schema(
    form: &Calcit,
    generics: &[Arc<str>],
    strict_named_refs: bool,
  ) -> Option<Arc<CalcitTypeAnnotation>> {
    let anonymous_values = Self::collect_malformed_fn_schema_values(form);

    if anonymous_values.is_empty() {
      return match form {
        Calcit::Map(xs) if xs.is_empty() => Some(Arc::new(CalcitTypeAnnotation::DynFn)),
        Calcit::List(xs) if matches!(xs.first(), Some(head) if Self::is_schema_map_literal_head(head)) && xs.len() == 1 => {
          Some(Arc::new(CalcitTypeAnnotation::DynFn))
        }
        _ => None,
      };
    }

    let _ = (generics, strict_named_refs);
    Some(Arc::new(CalcitTypeAnnotation::DynFn))
  }

  pub(super) fn parse_fn_features_from_form(form: Option<&Calcit>) -> Arc<HashSet<EdnTag>> {
    let Some(form) = form else {
      return Arc::new(HashSet::new());
    };
    match form {
      Calcit::Set(xs) => {
        let mut features = HashSet::with_capacity(xs.size());
        for item in xs.iter() {
          if let Calcit::Tag(tag) = item
            && tag.ref_str() != ASYNC_INVOCATION_FEATURE
          {
            features.insert(tag.clone());
          }
        }
        Arc::new(features)
      }
      Calcit::List(xs)
        if xs.first().is_some_and(|head| match head {
          Calcit::Symbol { sym, .. } => sym.as_ref() == "#{}",
          Calcit::Proc(CalcitProc::Set) => true,
          Calcit::Import(CalcitImport { ns, def, .. }) => ns.as_ref() == CORE_NS && def.as_ref() == "#{}",
          _ => false,
        }) =>
      {
        // Schema source is not evaluated: retain literal feature tags without
        // executing a set expression or accepting the reserved async marker.
        Arc::new(
          xs.iter()
            .skip(1)
            .filter_map(|item| match item {
              Calcit::Tag(tag) if tag.ref_str() != ASYNC_INVOCATION_FEATURE => Some(tag.clone()),
              _ => None,
            })
            .collect(),
        )
      }
      _ => Arc::new(HashSet::new()),
    }
  }

  /// Return whether a `hint-fn` schema marks the surrounding function as async.
  /// This is the checked invocation contract shared with JavaScript lowering.
  pub fn hint_form_marks_async(form: &Calcit) -> bool {
    if let Some(signature) = Self::checked_hint_signature(form) {
      return signature.is_async_invocation();
    }
    let Some(items) = Self::get_surrounding_hint_fn_items(form) else {
      return false;
    };
    let Some(payload) = items.get(1) else {
      return false;
    };
    if let Some(value) = Self::extract_schema_value_single(payload, "async") {
      return !matches!(value, Calcit::Nil | Calcit::Unit | Calcit::Bool(false));
    }
    Self::resolve_fn_type_alias_from_hint_payload(payload, &[], true).is_some_and(|sig| sig.is_async_invocation())
  }

  fn infer_hint_payload_namespace(form: &Calcit) -> Option<Arc<str>> {
    match form {
      Calcit::Symbol { info, .. } => Some(info.at_ns.clone()),
      Calcit::List(items) => {
        let is_quote = matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
          || matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "quote");
        if items.len() == 2 && is_quote {
          items.get(1).and_then(Self::infer_hint_payload_namespace)
        } else {
          items.first().and_then(Self::infer_hint_payload_namespace)
        }
      }
      _ => None,
    }
  }

  /// Resolve a `hint-fn` payload that names a `deftype` function-type alias
  /// (same-namespace, `:refer`/`:as` imported, qualified `ns/Alias`, or
  /// parameterized `(Alias Arg...)`) to its underlying `CalcitFnTypeAnnotation`.
  pub(super) fn resolve_fn_type_alias_from_hint_payload(
    form: &Calcit,
    generics: &[Arc<str>],
    strict_named_refs: bool,
  ) -> Option<Arc<CalcitFnTypeAnnotation>> {
    let parsed = match form {
      Calcit::Symbol { .. } | Calcit::Import(_) => Self::parse_type_annotation_form_inner(form, generics, strict_named_refs),
      Calcit::List(items) if !items.is_empty() => {
        let head = items.first()?;
        if Self::is_schema_map_literal_head(head) {
          return None;
        }
        if let Some(Ok(canonical)) = crate::calcit::type_expr::desugar_bare_form(form) {
          Self::parse_type_annotation_form_inner(&canonical, generics, strict_named_refs)
        } else {
          Self::parse_type_annotation_form_inner(form, generics, strict_named_refs)
        }
      }
      _ => return None,
    };

    if !matches!(parsed.as_ref(), Self::TypeRef(_, _)) {
      return None;
    }

    let declaring_ns = Self::infer_hint_payload_namespace(form).or_else(current_type_annotation_namespace);
    let qualified = match declaring_ns.as_deref() {
      Some(ns) => super::type_refs::qualify_namespace_type_refs(parsed, ns),
      None => parsed,
    };
    let expanded = qualified.resolve_non_constructor_type_alias()?;
    match expanded.as_ref() {
      Self::Fn(sig) => Some(sig.clone()),
      _ => None,
    }
  }

  fn fn_alias_declares_field(sig: &CalcitFnTypeAnnotation, field: &str) -> bool {
    match field {
      "args" | "return" => true,
      "generics" => !sig.generics.is_empty(),
      "where" => !sig.where_bounds.is_empty(),
      "rest" => sig.rest_type.is_some(),
      "kind" => matches!(sig.fn_kind, SchemaKind::Macro),
      "features" => !sig.features.is_empty(),
      "async" => sig.is_async_invocation(),
      _ => false,
    }
  }

  /// Return whether a source or preprocessed function definition carries an async hint.
  pub(crate) fn function_form_marks_async(form: &Calcit) -> bool {
    let Calcit::List(items) = form else {
      return false;
    };
    let body_start = if matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "fn") {
      2
    } else {
      3
    };
    items.iter().skip(body_start).any(Self::hint_form_marks_async)
  }

  pub(super) fn parse_fn_annotation_from_schema_form(
    form: &Calcit,
    generics: &[Arc<str>],
    strict_named_refs: bool,
  ) -> Option<Arc<CalcitTypeAnnotation>> {
    let fields = Self::collect_fn_schema_fields(form);
    if !fields.has_any {
      if let Some(sig) = Self::resolve_fn_type_alias_from_hint_payload(form, generics, strict_named_refs) {
        return Some(Arc::new(CalcitTypeAnnotation::Fn(sig)));
      }
      return Self::infer_malformed_fn_schema(form, generics, strict_named_refs);
    }

    let local_generics = fields.generics.and_then(Self::parse_generics_list).unwrap_or_default();
    let scope = Self::extend_generics_scope(generics, local_generics.as_slice());
    let where_bounds = fields
      .where_clause
      .map(|item| Self::parse_where_bounds_form(item, scope.as_slice(), strict_named_refs))
      .unwrap_or_default();
    let arg_types = fields
      .args
      .map(|args_form| Self::parse_schema_args_list(args_form, scope.as_slice(), strict_named_refs))
      .unwrap_or_default();
    let return_type = fields
      .returns
      .map(|item| Self::parse_type_annotation_form_inner(item, scope.as_slice(), strict_named_refs))
      .unwrap_or_else(|| Arc::new(Self::Dynamic));
    let rest_type = fields
      .rest
      .map(|item| Self::parse_type_annotation_form_inner(item, scope.as_slice(), strict_named_refs));
    let fn_kind = match fields.kind {
      Some(Calcit::Tag(tag)) if tag.ref_str() == "macro" => SchemaKind::Macro,
      Some(Calcit::Symbol { sym, .. }) if matches!(sym.as_ref(), ":macro" | "macro") => SchemaKind::Macro,
      _ => SchemaKind::Fn,
    };

    let mut features = Self::parse_fn_features_from_form(fields.features).as_ref().clone();
    if fields
      .async_invocation
      .is_some_and(|value| !matches!(value, Calcit::Nil | Calcit::Unit | Calcit::Bool(false)))
    {
      features.insert(EdnTag::from(ASYNC_INVOCATION_FEATURE));
    }
    let features = Arc::new(features);
    let open_reason = FnOpenReasonNote(fields.open.and_then(|value| match value {
      Calcit::Tag(tag) => FnOpenReason::parse(tag.ref_str()),
      Calcit::Symbol { sym, .. } => FnOpenReason::parse(sym),
      _ => None,
    }));

    let cases = Arc::new(
      fields
        .cases
        .map(|cases_form| Self::parse_schema_cases_list(cases_form, generics, strict_named_refs))
        .unwrap_or_default(),
    );

    Some(Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason,
      guard: fields
        .guard
        .map(|value| Self::parse_type_annotation_form_inner(value, scope.as_slice(), strict_named_refs)),
      cases,
      runtime_arity: None,
      generics: Arc::new(local_generics),
      where_bounds: Arc::new(where_bounds),
      arg_types,
      return_type,
      fn_kind,
      rest_type,
      features,
    }))))
  }

  pub(super) fn checked_hint_signature(form: &Calcit) -> Option<Arc<CalcitFnTypeAnnotation>> {
    let Calcit::List(items) = form else { return None };
    if let super::CalcitCallKind::TypedFnHint(signature, _) = items.call_kind() {
      Some(signature.clone())
    } else {
      None
    }
  }

  /// Retained defaults are not declarations of fields absent from the source.
  pub(super) fn checked_hint_signature_field(form: &Calcit, field: &str) -> Option<Arc<CalcitFnTypeAnnotation>> {
    let signature = Self::checked_hint_signature(form)?;
    if !Self::surrounding_fn_hint_declares(form, field) {
      return None;
    }
    Some(signature)
  }

  pub(crate) fn surrounding_fn_hint_declares(source: &Calcit, field: &str) -> bool {
    let Some(schema) = Self::get_surrounding_hint_fn_items(source).and_then(|items| items.get(1)) else {
      return false;
    };
    if Self::extract_schema_value_single(schema, field).is_some() {
      return true;
    }
    Self::resolve_fn_type_alias_from_hint_payload(schema, &[], true).is_some_and(|sig| Self::fn_alias_declares_field(&sig, field))
  }

  /// A partial body hint cannot erase fields declared by its owning definition.
  pub(crate) fn overlay_surrounding_fn_hint(
    source: &Calcit,
    declared: &CalcitFnTypeAnnotation,
    hinted: &CalcitFnTypeAnnotation,
  ) -> (CalcitFnTypeAnnotation, Option<TypeBindings>) {
    let present = |field| Self::surrounding_fn_hint_declares(source, field);
    // Both annotations describe one function, not two lexical scopes. Prove
    // the correspondence from explicitly overlapping types before inheriting
    // any fields; names or shared trait capabilities alone are not evidence.
    let source_hint = Self::source_surrounding_fn_signature(source, &declared.generics);
    let renaming = Self::surrounding_fn_binder_correspondence(source, declared, hinted);
    let aliases = source_hint
      .as_ref()
      .and_then(|original| Self::surrounding_fn_binder_correspondence(source, declared, original));
    let mut merged = match renaming.as_ref() {
      Some(renaming) => hinted.with_renamed_binders(renaming),
      None => hinted.clone(),
    };
    if !present("args") {
      merged.arg_types.clone_from(&declared.arg_types);
    }
    if !present("return") {
      merged.return_type = declared.return_type.clone();
    }
    if !present("generics") {
      merged.generics = declared.generics.clone();
    }
    if !present("where") {
      merged.where_bounds = declared.where_bounds.clone();
    }
    if !present("rest") {
      merged.rest_type.clone_from(&declared.rest_type);
    }
    if !present("kind") {
      merged.fn_kind = declared.fn_kind;
    }
    if !present("args") && !present("rest") {
      merged.runtime_arity = declared.runtime_arity;
    }
    merged.features = Arc::new(merged.features.union(declared.features.as_ref()).cloned().collect());
    (merged, aliases)
  }

  pub(super) fn source_surrounding_fn_signature(source: &Calcit, generics: &[Arc<str>]) -> Option<Arc<CalcitFnTypeAnnotation>> {
    let items = Self::get_surrounding_hint_fn_items(source)?;
    let annotation = Self::parse_fn_annotation_from_schema_form(items.get(1)?, generics, true)?;
    match annotation.as_ref() {
      Self::Fn(signature) => Some(signature.clone()),
      _ => None,
    }
  }

  /// Rebuild source-spelling aliases from the existing checked hint on replay.
  pub(crate) fn checked_hint_binder_aliases(source: &Calcit, generics: &[Arc<str>]) -> Option<TypeBindings> {
    let checked = Self::checked_hint_signature(source)?;
    let original = Self::source_surrounding_fn_signature(source, generics)?;
    Self::surrounding_fn_binder_correspondence(source, &checked, &original)
  }

  pub(super) fn surrounding_fn_binder_correspondence(
    source: &Calcit,
    declared: &CalcitFnTypeAnnotation,
    hinted: &CalcitFnTypeAnnotation,
  ) -> Option<TypeBindings> {
    if hinted.generics.is_empty() || hinted.generics.len() != declared.generics.len() {
      return None;
    }
    let mut inputs = vec![];
    if Self::surrounding_fn_hint_declares(source, "args") {
      inputs.extend(declared.arg_types.iter().zip(&hinted.arg_types));
    }
    if Self::surrounding_fn_hint_declares(source, "return") {
      inputs.push((&declared.return_type, &hinted.return_type));
    }
    if Self::surrounding_fn_hint_declares(source, "rest")
      && let (Some(actual), Some(expected)) = (&declared.rest_type, &hinted.rest_type)
    {
      inputs.push((actual, expected));
    }
    let expected = inputs.iter().map(|(_, expected)| (*expected).clone()).collect::<Vec<_>>();
    let actual = inputs.iter().map(|(actual, _)| (*actual).clone()).collect::<Vec<_>>();
    let mut proof = CallTypeProof::new(&hinted.generics, &expected, &actual);
    for (actual, expected) in inputs {
      if !proof.prove(actual, expected).is_proven() {
        return None;
      }
    }
    let mut renaming = TypeBindings::new();
    let mut targets = HashSet::new();
    for name in hinted.generics.iter() {
      let resolved = proof.result(&Self::TypeVar(name.clone()))?;
      let Self::TypeVar(target) = resolved.as_ref() else { return None };
      if !declared.generics.contains(target) || !targets.insert(target.clone()) {
        return None;
      }
      renaming.insert(name.clone(), resolved);
    }
    Some(renaming)
  }

  /// Extract a complete function annotation from the schema map carried by `hint-fn`.
  ///
  /// Both supported forms are accepted:
  ///
  /// - `(hint-fn schema)` inside a function body;
  /// - `(hint-fn target schema)` for refining a local function binding.
  pub fn extract_fn_annotation_from_hint_form(form: &Calcit) -> Option<Arc<CalcitTypeAnnotation>> {
    Self::extract_fn_annotation_from_hint_form_in_scope(form, &[])
  }

  pub(crate) fn extract_fn_annotation_from_hint_form_in_scope(
    form: &Calcit,
    generics: &[Arc<str>],
  ) -> Option<Arc<CalcitTypeAnnotation>> {
    if let Some(signature) = Self::checked_hint_signature(form) {
      return Some(Arc::new(Self::Fn(signature)));
    }
    let items = Self::get_hint_fn_items(form)?;
    if !matches!(items.len(), 2 | 3) {
      return None;
    }
    Self::parse_fn_annotation_from_schema_form(items.get(items.len() - 1)?, generics, true)
  }

  pub(crate) fn extract_surrounding_fn_annotation_from_hint_form(form: &Calcit) -> Option<Arc<CalcitTypeAnnotation>> {
    Self::extract_surrounding_fn_annotation_from_hint_form_in_scope(form, &[])
  }

  pub fn extract_surrounding_fn_annotation_from_hint_form_in_scope(
    form: &Calcit,
    generics: &[Arc<str>],
  ) -> Option<Arc<CalcitTypeAnnotation>> {
    Self::get_surrounding_hint_fn_items(form)?;
    Self::extract_fn_annotation_from_hint_form_in_scope(form, generics)
  }

  /// Extract arg types from a schema hint-fn form, e.g. `(HintFn {:args ([] :number :fn) :return :number})`.
  ///
  /// Returns `None` if the hint-fn was not found or has no `:args` key. Used in `syntax::defn` as
  /// the highest-priority source for `CalcitFn.arg_types` (before `assert-type` body scanning).
  pub fn extract_arg_types_from_hint_form(form: &Calcit, params: &[Arc<str>]) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
    if let Some(signature) = Self::checked_hint_signature_field(form, "args") {
      let mut types = signature.arg_types.clone();
      types.truncate(params.len());
      types.resize(params.len(), DYNAMIC_TYPE.clone());
      return Some(types);
    }
    let generics = Self::extract_generics_from_hint_form(form).unwrap_or_default();
    let items = Self::get_surrounding_hint_fn_items(form)?;
    for item in items.iter().skip(1) {
      if let Some(args_form) = Self::extract_schema_value_single(item, "args") {
        let types = Self::parse_schema_args_types(args_form, params.len(), generics.as_slice());
        return Some(types);
      }
      if let Some(signature) = Self::resolve_fn_type_alias_from_hint_payload(item, generics.as_slice(), true) {
        let mut types = signature.arg_types.clone();
        types.truncate(params.len());
        types.resize(params.len(), DYNAMIC_TYPE.clone());
        return Some(types);
      }
    }
    None
  }

  /// Convert a type-annotation [`Edn`] value into its equivalent [`Calcit`] form so that
  /// [`Self::parse_type_annotation_form`] can be reused without duplicating its logic.
  /// Only the variants that appear inside schema type expressions need to be handled:
  /// Preserve nested schema metadata as well as type expressions.
  pub(crate) fn edn_type_to_calcit(form: &Edn) -> Calcit {
    match form {
      Edn::Nil => Calcit::Nil,
      Edn::Bool(value) => Calcit::Bool(*value),
      Edn::Tag(t) => Calcit::Tag(t.clone()),
      Edn::Str(s) => Calcit::Str(s.clone()),
      Edn::Symbol(s) => Calcit::Symbol {
        sym: s.clone(),
        info: Arc::new(CalcitSymbolInfo {
          at_ns: Arc::from(CORE_NS),
          at_def: Arc::from("type-annotation"),
        }),
        location: None,
      },
      Edn::List(xs) => {
        let items: Vec<Calcit> = xs.0.iter().map(Self::edn_type_to_calcit).collect();
        Calcit::List(Arc::new(CalcitList::from(items.as_slice())))
      }
      Edn::Set(xs) => Calcit::Set(xs.0.iter().map(Self::edn_type_to_calcit).collect()),
      Edn::Map(xs) => {
        let mut ys = rpds::HashTrieMap::new_sync();
        for (k, v) in &xs.0 {
          ys.insert_mut(Self::edn_type_to_calcit(k), Self::edn_type_to_calcit(v));
        }
        Calcit::Map(ys)
      }
      Edn::Enum(view) => Calcit::Enum(CalcitEnumValue {
        tag: Arc::new(Self::edn_type_to_calcit(&Edn::Symbol(view.variant.clone()))),
        extra: view.extra.iter().map(Self::edn_type_to_calcit).collect::<Vec<_>>().into(),
        sum_type: None,
      }),
      _ => Calcit::Nil,
    }
  }

  /// Parse a standalone schema type expression from its snapshot EDN form.
  ///
  /// Unlike function schemas, top-level data annotations such as
  /// `(:: :ref :number)` or `(:: :list 'app/Item)` do not carry an argument
  /// scope. Named symbols are therefore interpreted as type references.
  pub fn parse_type_annotation_from_edn(form: &Edn) -> Arc<CalcitTypeAnnotation> {
    Self::parse_type_annotation_form_inner(&Self::edn_type_to_calcit(form), &[], true)
  }

  /// Parse a phase-aware macro signature. Runtime function schemas are not
  /// macro contracts and must be rejected by the Snapshot loader.
  pub fn parse_macro_signature_from_edn(schema: &Edn) -> Option<MacroSignature> {
    let (map, wrapped_macro) = match schema {
      Edn::Map(map) => (map, false),
      Edn::Enum(view) if matches!(view.variant.as_ref(), "macro" | "Macro") => match view.extra.first() {
        Some(Edn::Map(map)) => (map, true),
        _ => return None,
      },
      _ => return None,
    };
    let tagged_macro = matches!(map.tag_get("kind"), Some(Edn::Tag(tag)) if tag.ref_str() == "macro");
    if !wrapped_macro && !tagged_macro {
      return None;
    }

    let strict = ["required", "optional", "expansion", "capabilities"]
      .iter()
      .any(|key| map.tag_get(key).is_some());
    if !strict {
      return None;
    }

    let generics: Vec<Arc<str>> = match map.tag_get("generics") {
      None => vec![],
      Some(Edn::List(xs)) => xs
        .0
        .iter()
        .map(|item| match item {
          Edn::Symbol(name) if !name.starts_with('\'') => Some(name.clone()),
          _ => None,
        })
        .collect::<Option<Vec<_>>>()?,
      Some(_) => return None,
    };
    let parse_contracts = |field: Option<&Edn>| -> Option<Vec<MacroSyntaxType>> {
      match field {
        None => Some(vec![]),
        Some(Edn::List(xs)) => xs
          .0
          .iter()
          .map(|item| MacroSignature::parse_contract(item, generics.as_slice()))
          .collect(),
        Some(_) => None,
      }
    };
    let required_inputs = parse_contracts(map.tag_get("required"))?;
    let optional_inputs = parse_contracts(map.tag_get("optional"))?;
    let rest_input = match map.tag_get("rest") {
      Some(item) => Some(MacroSignature::parse_contract(item, generics.as_slice())?),
      None => None,
    };
    let expansion = MacroSignature::parse_expansion(map.tag_get("expansion"), generics.as_slice())?;
    let where_bounds = map
      .tag_get("where")
      .and_then(|value| Self::parse_where_bounds_from_edn(value, generics.as_slice()))
      .unwrap_or_default();
    let features = map
      .tag_get("features")
      .and_then(|value| match value {
        Edn::Set(xs) => Some(Arc::new(
          xs.0
            .iter()
            .filter_map(|item| match item {
              Edn::Tag(tag) => Some(tag.clone()),
              _ => None,
            })
            .collect(),
        )),
        _ => None,
      })
      .unwrap_or_default();
    let capabilities = match map.tag_get("capabilities") {
      None => Arc::new(HashSet::new()),
      Some(Edn::Set(xs)) => Arc::new(
        xs.0
          .iter()
          .map(|item| match item {
            Edn::Tag(tag) => MacroCapability::parse(tag.ref_str()),
            _ => None,
          })
          .collect::<Option<HashSet<_>>>()?,
      ),
      Some(_) => return None,
    };
    Some(MacroSignature {
      generics: Arc::new(generics),
      where_bounds: Arc::new(where_bounds),
      required_inputs: Arc::new(required_inputs),
      optional_inputs: Arc::new(optional_inputs),
      rest_input,
      expansion,
      capabilities,
      features,
    })
  }

  /// Parse a schema [`Edn`] map value (as stored in [`crate::snapshot::CodeEntry::schema`])
  /// directly into a [`CalcitFnTypeAnnotation`], without going through a Cirru/Calcit roundtrip.
  ///
  /// Accepts both a plain schema map and the canonical wrapped form `(:: 'Fn ({} ...))`
  /// or `(:: 'Macro ({} ...))`, plus legacy `:fn` / `:macro` tags.
  /// Returns `None` only when the input does not look like a function schema at all.
  pub fn parse_fn_schema_from_edn(schema: &Edn) -> Option<CalcitFnTypeAnnotation> {
    let mut wrapped_kind: Option<SchemaKind> = None;
    let map = match schema {
      Edn::Map(map) => map,
      Edn::Enum(view) if matches!(view.variant.as_ref(), "fn" | "macro" | "Fn" | "Macro") => {
        wrapped_kind = match view.variant.as_ref() {
          "macro" | "Macro" => Some(SchemaKind::Macro),
          _ => Some(SchemaKind::Fn),
        };
        match view.extra.first() {
          Some(Edn::Map(map)) => map,
          _ => return None,
        }
      }
      _ => return None,
    };

    let has_schema_fields = ["kind", "args", "return", "generics", "where", "rest", "features", "async", "open"]
      .iter()
      .any(|key| map.tag_get(key).is_some());
    if !has_schema_fields {
      return None;
    }
    if ["required", "optional", "expansion", "capabilities"]
      .iter()
      .any(|key| map.tag_get(key).is_some())
    {
      return None;
    }

    let generics: Vec<Arc<str>> = match map.tag_get("generics") {
      None => vec![],
      Some(Edn::List(xs)) => xs
        .0
        .iter()
        .map(|x| match x {
          Edn::Symbol(s) if !s.starts_with('\'') => Some(Arc::from(s.as_ref())),
          _ => None,
        })
        .collect::<Option<Vec<_>>>()?,
      Some(_) => return None,
    };

    let arg_types: Vec<Arc<CalcitTypeAnnotation>> = map
      .tag_get("args")
      .and_then(|v| if let Edn::List(xs) = v { Some(xs) } else { None })
      .map(|xs| {
        xs.0
          .iter()
          .map(|x| Self::parse_type_annotation_form_with_generics(&Self::edn_type_to_calcit(x), generics.as_slice()))
          .collect()
      })
      .unwrap_or_default();

    let return_type = map
      .tag_get("return")
      .map(|v| Self::parse_type_annotation_form_with_generics(&Self::edn_type_to_calcit(v), generics.as_slice()))
      .unwrap_or_else(|| crate::calcit::DYNAMIC_TYPE.clone());
    let where_bounds = map
      .tag_get("where")
      .and_then(|value| Self::parse_where_bounds_from_edn(value, generics.as_slice()))
      .unwrap_or_default();

    let fn_kind = match map.tag_get("kind") {
      Some(Edn::Tag(t)) if t.ref_str() == "macro" => SchemaKind::Macro,
      _ => wrapped_kind.unwrap_or(SchemaKind::Fn),
    };
    let rest_type = map
      .tag_get("rest")
      .map(|v| Self::parse_type_annotation_form_with_generics(&Self::edn_type_to_calcit(v), generics.as_slice()));
    let mut features = map
      .tag_get("features")
      .and_then(|v| {
        if let Edn::Set(xs) = v {
          let mut set = HashSet::with_capacity(xs.len());
          for item in xs.0.iter() {
            if let Edn::Tag(tag) = item {
              set.insert(tag.clone());
            }
          }
          Some(Arc::new(set))
        } else {
          None
        }
      })
      .unwrap_or_default()
      .as_ref()
      .clone();
    features.retain(|feature| feature.ref_str() != ASYNC_INVOCATION_FEATURE);
    if matches!(map.tag_get("async"), Some(Edn::Bool(true))) {
      features.insert(EdnTag::from(ASYNC_INVOCATION_FEATURE));
    }
    let features = Arc::new(features);
    let open_reason = FnOpenReasonNote(match map.tag_get("open") {
      Some(Edn::Tag(tag)) => FnOpenReason::parse(tag.ref_str()),
      _ => None,
    });
    let cases = Arc::new(
      map
        .tag_get("cases")
        .and_then(|v| match v {
          Edn::List(xs) => Some(
            xs.0
              .iter()
              .filter_map(
                |item| match Self::parse_type_annotation_form_with_generics(&Self::edn_type_to_calcit(item), &[]).as_ref() {
                  CalcitTypeAnnotation::Fn(signature) => Some(signature.clone()),
                  _ => None,
                },
              )
              .collect::<Vec<_>>(),
          ),
          _ => None,
        })
        .unwrap_or_default(),
    );
    Some(CalcitFnTypeAnnotation {
      open_reason,
      guard: map
        .tag_get("guard")
        .map(|value| Self::parse_type_annotation_form_with_generics(&Self::edn_type_to_calcit(value), generics.as_slice())),
      cases,
      runtime_arity: None,
      generics: Arc::new(generics),
      where_bounds: Arc::new(where_bounds),
      arg_types,
      return_type,
      fn_kind,
      rest_type,
      features,
    })
  }

  pub(super) fn parse_generics_list(form: &Calcit) -> Option<Vec<Arc<str>>> {
    let Calcit::List(items) = form else {
      return None;
    };

    // Skip a leading `[]` list-constructor head so that `([] 'T 'U)` is accepted
    // as a generics list with two TypeVars.
    let start = if items.first().map(Self::is_args_list_head).unwrap_or(false) {
      1
    } else {
      0
    };

    let mut vars = Vec::with_capacity(items.len());
    for item in items.iter().skip(start) {
      if let Some(name) = Self::parse_type_var_form(item) {
        vars.push(name);
        continue;
      }
      if let Calcit::Symbol { sym, .. } = item {
        let stripped = sym.trim_start_matches('\'');
        let n_quotes = sym.len() - stripped.len();
        if n_quotes > 0 {
          eprintln!("[Error] Generic type variable `{sym}` has excess leading quotes — expected plain uppercase like `'T`");
        }
        vars.push(Arc::from(stripped));
        continue;
      }
      return None;
    }
    Some(vars)
  }

  /// Summarize definition code for `calcit query def` output.
  ///
  /// Note: editor mode has no macro expansion, so only display what can be
  /// statically observed (e.g. `hint-fn`, `assert-type`). If no hints are found,
  /// return `None` to avoid noisy output.
  pub fn summarize_code(code: &Calcit) -> Option<String> {
    let mut list: &CalcitList = match code {
      Calcit::List(xs) => xs,
      _ => return None,
    };

    if list.is_empty() {
      return None;
    }

    // Snapshot code is often wrapped with (quote ...), unwrap if possible.
    let is_quote_head = match list.first() {
      Some(Calcit::Syntax(CalcitSyntax::Quote, _)) => true,
      Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "quote" => true,
      Some(Calcit::Import(CalcitImport { ns, def, .. })) if &**ns == CORE_NS && &**def == "quote" => true,
      _ => false,
    };

    if is_quote_head {
      if list.len() == 2 {
        if let Some(Calcit::List(inner)) = list.get(1) {
          list = inner;
        } else {
          return None;
        }
      } else {
        return None;
      }
    }

    let head = list.first()?;
    let is_defn =
      matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "defn") || matches!(head, Calcit::Syntax(CalcitSyntax::Defn, _));
    let is_defmacro = matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "defmacro")
      || matches!(head, Calcit::Syntax(CalcitSyntax::Defmacro, _));
    if is_defn || is_defmacro {
      let mut generics = vec![];
      let mut return_type = Arc::new(Self::Dynamic);
      let mut arg_names = vec![];
      let mut arg_types = HashMap::new();

      if let Some(Calcit::List(args)) = list.get(2) {
        for arg in args.iter() {
          if let Calcit::Symbol { sym, .. } = arg {
            arg_names.push(sym.to_owned());
          }
        }
      }

      for i in 3..list.len() {
        if let Some(form) = list.get(i)
          && let Some(g) = Self::extract_generics_from_hint_form(form)
        {
          generics = g;
        }
      }

      // Scan body forms for available hints only; do not expand macros.
      for i in 3..list.len() {
        if let Some(form) = list.get(i) {
          if let Some(ret) = Self::extract_return_type_from_hint_form(form) {
            return_type = ret;
          }
          if let Calcit::List(inner) = form {
            let is_assert = match inner.first() {
              Some(Calcit::Syntax(CalcitSyntax::AssertType, _)) => true,
              Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "assert-type" => true,
              _ => false,
            };
            if is_assert
              && inner.len() == 3
              && let (Some(Calcit::Symbol { sym, .. }), Some(type_form)) = (inner.get(1), inner.get(2))
            {
              let t = Self::parse_type_annotation_form_with_generics(type_form, generics.as_slice());
              arg_types.insert(sym.to_owned(), t);
            }
          }
        }
      }

      let mut final_arg_types = vec![];
      for name in &arg_names {
        final_arg_types.push(arg_types.get(name).cloned().unwrap_or_else(|| Arc::new(Self::Dynamic)));
      }

      let has_hints = !generics.is_empty()
        || !matches!(return_type.as_ref(), Self::Dynamic)
        || final_arg_types.iter().any(|t| !matches!(t.as_ref(), Self::Dynamic));
      if !has_hints {
        return None;
      }

      let signature = CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(generics),
        where_bounds: Arc::new(vec![]),
        arg_types: final_arg_types,
        return_type,
        fn_kind: SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      };
      return Some(signature.render_signature_brief());
    }
    None
  }

  /// Collect arg type hints for function parameters by scanning `assert-type` in body forms.
  ///
  /// This is intentionally different from return-type handling: return-type uses `hint-fn`, while
  /// arg types are sourced from `assert-type` inside function bodies. If no `assert-type` is found,
  /// the parameter stays `dynamic` and no checking occurs.
  pub fn collect_arg_type_hints_from_body(
    body_items: &[Calcit],
    params: &[Arc<str>],
    generics: &[Arc<str>],
  ) -> Vec<Arc<CalcitTypeAnnotation>> {
    let mut arg_types = vec![DYNAMIC_TYPE.clone(); params.len()];
    if params.is_empty() {
      return arg_types;
    }

    let mut param_index: std::collections::HashMap<Arc<str>, usize> = std::collections::HashMap::with_capacity(params.len());
    for (idx, sym) in params.iter().enumerate() {
      param_index.entry(sym.to_owned()).or_insert(idx);
    }

    for form in body_items {
      Self::scan_body_for_arg_types(form, &param_index, generics, &mut arg_types);
    }

    arg_types
  }

  /// Walk a form tree to find `(assert-type <param> <type>)` and map it to the param index.
  ///
  /// Unlike `parse_type_annotation_form`, this inspects raw body forms and ignores nested defn/defmacro.
  pub(super) fn scan_body_for_arg_types(
    form: &Calcit,
    param_index: &std::collections::HashMap<Arc<str>, usize>,
    generics: &[Arc<str>],
    arg_types: &mut [Arc<CalcitTypeAnnotation>],
  ) {
    fn is_trait_annotation(ann: &CalcitTypeAnnotation) -> bool {
      matches!(ann, CalcitTypeAnnotation::Trait(_) | CalcitTypeAnnotation::TraitSet(_))
        || matches!(ann, CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred) if is_trait_annotation(inner.as_ref()))
    }

    fn is_dynamic_annotation(ann: &CalcitTypeAnnotation) -> bool {
      matches!(ann, CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::DynFn)
        || matches!(ann, CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred) if is_dynamic_annotation(inner.as_ref()))
    }

    fn is_concrete_annotation(ann: &CalcitTypeAnnotation) -> bool {
      !is_dynamic_annotation(ann) && !is_trait_annotation(ann)
    }

    let Calcit::List(list) = form else { return };

    if let Some((target, trait_forms)) = Self::extract_assert_traits_args(list) {
      let sym = match target {
        Calcit::Symbol { sym, .. } => sym.to_owned(),
        Calcit::Local(local) => local.sym.to_owned(),
        _ => return,
      };

      if let Some(&idx) = param_index.get(&sym) {
        if is_concrete_annotation(arg_types[idx].as_ref()) {
          return;
        }
        let mut traits: Vec<Arc<CalcitTrait>> = vec![];
        let mut non_trait: Option<Arc<CalcitTypeAnnotation>> = None;
        for form in trait_forms {
          let parsed = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(form, generics);
          match parsed.as_ref() {
            CalcitTypeAnnotation::Trait(trait_def) => traits.push(trait_def.to_owned()),
            _ => {
              if non_trait.is_none() {
                non_trait = Some(parsed);
              }
            }
          }
        }

        if !traits.is_empty() {
          if traits.len() == 1 && non_trait.is_none() {
            arg_types[idx] = Arc::new(CalcitTypeAnnotation::Trait(traits.remove(0)));
          } else {
            arg_types[idx] = Arc::new(CalcitTypeAnnotation::TraitSet(Arc::new(traits)));
          }
        } else if let Some(fallback) = non_trait {
          arg_types[idx] = fallback;
        }
      }
      return;
    }

    if let Some((target, type_expr)) = Self::extract_assert_type_args(list) {
      let sym = match target {
        Calcit::Symbol { sym, .. } => sym.to_owned(),
        Calcit::Local(local) => local.sym.to_owned(),
        _ => return,
      };

      if let Some(&idx) = param_index.get(&sym) {
        arg_types[idx] = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(type_expr, generics);
      }
      return;
    }

    let head_is_nested_defn = matches!(
      list.first(),
      Some(Calcit::Syntax(CalcitSyntax::Defn, _)) | Some(Calcit::Syntax(CalcitSyntax::Defmacro, _))
    );
    if head_is_nested_defn {
      return;
    }

    for item in list.iter() {
      Self::scan_body_for_arg_types(item, param_index, generics, arg_types);
    }
  }

  /// Extract `(assert-type target type-expr)` from a list.
  ///
  /// This differs from `preprocess_asset_type`: here we only read the raw AST to discover hints
  /// for function parameters, without mutating scopes or locals.
  pub(super) fn extract_assert_type_args(list: &CalcitList) -> Option<(&Calcit, &Calcit)> {
    match list.first() {
      Some(Calcit::Syntax(CalcitSyntax::AssertType, _)) => {}
      Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "assert-type" => {}
      _ => return None,
    }

    let target = list.get(1)?;
    let type_expr = list.get(2)?;
    Some((target, type_expr))
  }

  pub(super) fn extract_assert_traits_args(list: &CalcitList) -> Option<(&Calcit, Vec<&Calcit>)> {
    match list.first() {
      Some(Calcit::Syntax(CalcitSyntax::AssertTraits, _)) => {}
      Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "assert-traits" => {}
      _ => return None,
    }

    let target = list.get(1)?;
    let mut trait_forms: Vec<&Calcit> = vec![];
    for item in list.iter().skip(2) {
      trait_forms.push(item);
    }
    if trait_forms.is_empty() {
      return None;
    }
    Some((target, trait_forms))
  }

  pub fn parse_type_annotation_form(form: &Calcit) -> Arc<CalcitTypeAnnotation> {
    Self::parse_type_annotation_form_inner(form, &[], false)
  }

  pub fn parse_type_annotation_form_with_generics(form: &Calcit, generics: &[Arc<str>]) -> Arc<CalcitTypeAnnotation> {
    Self::parse_type_annotation_form_inner(form, generics, true)
  }

  fn parse_ref_open_reason(form: Option<&Calcit>) -> FnOpenReasonNote {
    let Some(form) = form else {
      return FnOpenReasonNote(None);
    };
    let reason = match form {
      Calcit::Map(map) if map.size() == 1 => {
        match map.get(&Calcit::tag("open")).or_else(|| map.get(&Calcit::Str(Arc::from(":open")))) {
          Some(Calcit::Tag(tag)) => FnOpenReason::parse(tag.ref_str()),
          Some(Calcit::Symbol { sym, .. }) => FnOpenReason::parse(sym),
          Some(Calcit::Str(text)) if text.starts_with(':') => FnOpenReason::parse(text),
          Some(Calcit::CirruQuote(cirru_parser::Cirru::Leaf(leaf))) => FnOpenReason::parse(leaf),
          _ => None,
        }
      }
      Calcit::List(xs) if xs.len() == 2 => {
        let is_map_head = matches!(
          xs.first(),
          Some(Calcit::Symbol { sym, .. }) if matches!(sym.as_ref(), "{}" | "&{}")
        ) || matches!(xs.first(), Some(Calcit::Proc(crate::calcit::CalcitProc::NativeMap)));
        if !is_map_head {
          return FnOpenReasonNote(None);
        }
        let Some(Calcit::List(pair)) = xs.get(1) else {
          return FnOpenReasonNote(None);
        };
        if pair.len() != 2 || !matches!(pair.first(), Some(Calcit::Tag(tag)) if tag.ref_str() == "open") {
          return FnOpenReasonNote(None);
        }
        match pair.get(1) {
          Some(Calcit::Tag(tag)) => FnOpenReason::parse(tag.ref_str()),
          Some(Calcit::Symbol { sym, .. }) => FnOpenReason::parse(sym),
          Some(Calcit::CirruQuote(cirru_parser::Cirru::Leaf(leaf))) => FnOpenReason::parse(leaf),
          _ => None,
        }
      }
      _ => None,
    };
    FnOpenReasonNote(reason)
  }

  fn parse_assoc_type_symbol(raw: &str, generics: &[Arc<str>], strict_named_refs: bool) -> Option<Arc<CalcitTypeAnnotation>> {
    let (base_name, assoc_name) = raw.split_once("::")?;
    if base_name.is_empty() || assoc_name.is_empty() || assoc_name.contains("::") {
      return None;
    }
    let base = if let Some(generic) = Self::generic_in_scope(generics, base_name) {
      Arc::new(Self::TypeVar(generic))
    } else if base_name == "Self" {
      Arc::new(Self::TypeVar(Arc::from("Self")))
    } else if let Some(builtin) = Self::builtin_type_from_symbol_name(base_name) {
      Arc::new(builtin)
    } else if strict_named_refs || base_name.contains('/') {
      Arc::new(Self::TypeRef(Arc::from(base_name), Arc::new(vec![])))
    } else {
      Arc::new(Self::TypeVar(Arc::from(base_name)))
    };
    Some(Arc::new(Self::AssocType(base, EdnTag::new(assoc_name), Arc::new(vec![]))))
  }

  pub(super) fn parse_type_annotation_form_inner(
    form: &Calcit,
    generics: &[Arc<str>],
    strict_named_refs: bool,
  ) -> Arc<CalcitTypeAnnotation> {
    let is_list_tag = |tag: &EdnTag| tag.ref_str().trim_start_matches(':') == "list";
    let is_map_tag = |tag: &EdnTag| tag.ref_str().trim_start_matches(':') == "map";
    let is_set_tag = |tag: &EdnTag| tag.ref_str().trim_start_matches(':') == "set";
    let is_ref_tag = |tag: &EdnTag| tag.ref_str().trim_start_matches(':') == "ref";

    let parse_nested = |item: &Calcit| Self::parse_type_annotation_form_inner(item, generics, strict_named_refs);

    if matches!(form, Calcit::Nil) {
      return DYNAMIC_TYPE.clone();
    }

    // `quote $ Fn …` and `quote $ List …` are compact spellings of the
    // canonical forms; without this a quoted list would parse as a List value.
    match crate::calcit::type_expr::desugar_quoted_form(form) {
      Some(Ok(canonical)) => return parse_nested(&canonical),
      Some(Err(message)) => {
        eprintln!("[Error] invalid compact type expression: {message}");
        return DYNAMIC_TYPE.clone();
      }
      None => {}
    }

    // A definition value used in a type-expression position denotes its
    // instance type. Runtime expression inference still classifies the same
    // value as StructDef/EnumDef; this branch is deliberately schema-only.
    match form {
      Calcit::StructDef(struct_def) => {
        return Arc::new(CalcitTypeAnnotation::Struct(struct_def.to_owned(), Arc::new(vec![])));
      }
      Calcit::EnumDef(enum_def) => {
        return Arc::new(CalcitTypeAnnotation::Enum(enum_def.to_owned(), Arc::new(vec![])));
      }
      _ => {}
    }

    if let Some(name) = Self::parse_type_var_form(form) {
      if let Some(assoc) = Self::parse_assoc_type_symbol(&name, generics, strict_named_refs) {
        return assoc;
      }
      if let Some(open) = Self::open_family_type(&name) {
        return open;
      }
      if let Some(builtin) = Self::builtin_type_from_symbol_name(&name).filter(|_| !Self::generics_contains(generics, &name)) {
        return Arc::new(builtin);
      }
      // Compact type expressions spell a slot `'*name`, the same symbol a
      // Snapshot schema stores, so a quoted slot is still a slot in code.
      if let Some(slot_name) = name.strip_prefix('*')
        && !slot_name.is_empty()
      {
        return Arc::new(CalcitTypeAnnotation::TypeSlot(Arc::from(slot_name)));
      }
      // A qualified quoted name cannot be a lexical type variable. Preserve
      // it as a nominal reference even in unscoped `assert-type` forms, so a
      // later Struct field access can resolve its declaration.
      return if (strict_named_refs || name.contains('/')) && !Self::generics_contains(generics, &name) {
        let qualified_name = Self::extract_type_ref_name(form).unwrap_or_else(|| name.clone());
        Arc::new(CalcitTypeAnnotation::TypeRef(qualified_name, Arc::new(vec![])))
      } else {
        Arc::new(CalcitTypeAnnotation::TypeVar(
          Self::generic_in_scope(generics, &name).unwrap_or(name),
        ))
      };
    }

    if let Calcit::Symbol { sym, .. } = form {
      if let Some(assoc) = Self::parse_assoc_type_symbol(sym.trim_start_matches('\''), generics, strict_named_refs) {
        return assoc;
      }
      if let Some(open) = Self::open_family_type(sym) {
        return open;
      }
      if let Some(builtin) = Self::builtin_type_from_symbol_name(sym).filter(|_| !Self::generics_contains(generics, sym)) {
        return Arc::new(builtin);
      }
      // Qualified names in a type position refer to definitions. Preserve
      // them for runtime assertions as well as scoped static checks.
      if !sym.starts_with('\'') && sym.contains('/') {
        return Arc::new(CalcitTypeAnnotation::TypeRef(sym.clone(), Arc::new(vec![])));
      }
      if sym.starts_with('\'') {
        let stripped = sym.trim_start_matches('\'');
        if let Some(slot_name) = stripped.strip_prefix('*')
          && !slot_name.is_empty()
        {
          return Arc::new(CalcitTypeAnnotation::TypeSlot(Arc::from(slot_name)));
        }
        let n_quotes = sym.len() - stripped.len();
        if n_quotes > 1 {
          eprintln!("[Error] Type variable `{sym}` has excess leading quotes — expected a single-quoted uppercase symbol like `'T`");
        }
        return if (strict_named_refs || stripped.contains('/')) && !Self::generics_contains(generics, stripped) {
          Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(stripped), Arc::new(vec![])))
        } else {
          Arc::new(CalcitTypeAnnotation::TypeVar(
            Self::generic_in_scope(generics, stripped).unwrap_or_else(|| Arc::from(stripped)),
          ))
        };
      }
      // Type slot reference: *name → TypeSlot(name)
      if sym.starts_with('*') {
        let slot_name = sym.trim_start_matches('*');
        if !slot_name.is_empty() {
          return Arc::new(CalcitTypeAnnotation::TypeSlot(Arc::from(slot_name)));
        }
      }
      if let Some(generic) = Self::generic_in_scope(generics, sym) {
        return Arc::new(Self::TypeVar(generic));
      }
    }

    if let Calcit::Enum(enum_value) = form {
      if let Some(struct_def) = resolve_struct_def(enum_value.tag.as_ref()) {
        let args = enum_value.extra.iter().map(parse_nested).collect::<Vec<_>>();
        return Arc::new(CalcitTypeAnnotation::Struct(Arc::new(struct_def), Arc::new(args)));
      }
      if let Calcit::Tag(tag) = enum_value.tag.as_ref() {
        if is_list_tag(tag) {
          if enum_value.extra.len() > 1 {
            eprintln!("[Warn] :list expects at most 1 argument, got {}", enum_value.extra.len());
          }
          if let Some(inner_form) = enum_value.extra.first() {
            return Arc::new(CalcitTypeAnnotation::List(parse_nested(inner_form)));
          }
          return Arc::new(CalcitTypeAnnotation::List(DYNAMIC_TYPE.clone()));
        }
        if is_map_tag(tag) {
          if enum_value.extra.len() > 2 {
            eprintln!("[Warn] :map expects at most 2 arguments, got {}", enum_value.extra.len());
          }
          let key_type = enum_value.extra.first().map(parse_nested).unwrap_or_else(|| DYNAMIC_TYPE.clone());
          let val_type = enum_value.extra.get(1).map(parse_nested).unwrap_or_else(|| DYNAMIC_TYPE.clone());
          return Arc::new(CalcitTypeAnnotation::Map(key_type, val_type));
        }
        if is_set_tag(tag) {
          if enum_value.extra.len() > 1 {
            eprintln!("[Warn] :set expects at most 1 argument, got {}", enum_value.extra.len());
          }
          if let Some(inner_form) = enum_value.extra.first() {
            return Arc::new(CalcitTypeAnnotation::Set(parse_nested(inner_form)));
          }
          return Arc::new(CalcitTypeAnnotation::Set(DYNAMIC_TYPE.clone()));
        }
        if is_ref_tag(tag) {
          if enum_value.extra.len() > 2 {
            eprintln!("[Warn] :ref expects at most 2 arguments, got {}", enum_value.extra.len());
          }
          let open_reason = Self::parse_ref_open_reason(enum_value.extra.get(1));
          if let Some(inner_form) = enum_value.extra.first() {
            return Arc::new(CalcitTypeAnnotation::Ref(parse_nested(inner_form), open_reason));
          }
          return Arc::new(CalcitTypeAnnotation::Ref(DYNAMIC_TYPE.clone(), open_reason));
        }
        if tag.ref_str().trim_start_matches(':') == "fn" {
          if let Some(schema_form) = enum_value.extra.first()
            && let Some(parsed) = Self::parse_fn_annotation_from_schema_form(schema_form, generics, strict_named_refs)
          {
            return parsed;
          }
          if enum_value.extra.is_empty() {
            return Arc::new(CalcitTypeAnnotation::DynFn);
          }
          emit_legacy_fn_type_syntax_warning(":: :fn $ {} ...", form);
          return Arc::new(CalcitTypeAnnotation::DynFn);
        }
      }

      let base_name = Self::canonical_type_form_name(enum_value.tag.as_ref());
      if base_name == Some("Ref") {
        let inner = enum_value.extra.first().map(&parse_nested).unwrap_or_else(|| DYNAMIC_TYPE.clone());
        let open_reason = Self::parse_ref_open_reason(enum_value.extra.get(1));
        if enum_value.extra.len() > 2 || (enum_value.extra.len() == 2 && open_reason.0.is_none()) {
          eprintln!(
            "[Warn] Ref expects 1 inner type and optional (:open <reason>), got {}",
            enum_value.extra.len()
          );
        }
        return Arc::new(CalcitTypeAnnotation::Ref(inner, open_reason));
      }
      let base = Self::parse_type_annotation_form_inner(enum_value.tag.as_ref(), generics, strict_named_refs);
      let args = enum_value.extra.iter().map(parse_nested).collect::<Vec<_>>();
      if args.is_empty() && matches!(base.as_ref(), CalcitTypeAnnotation::Numeric(_)) {
        return base;
      }
      if let Some(name) = base_name {
        if args.is_empty()
          && matches!(
            name,
            "Dynamic"
              | "Nil"
              | "Unit"
              | "Bool"
              | "Number"
              | "String"
              | "Symbol"
              | "Tag"
              | "List"
              | "Map"
              | "Set"
              | "Fn"
              | "Ref"
              | "Buffer"
              | "BufList"
              | "CirruQuote"
              | "Method"
              | "JsObject"
              | "FfiResource"
              | "Any"
              | "Record"
              | "Struct"
              | "Enum"
              | "Trait"
              | "Impl"
              | "Syntax"
          )
        {
          return base;
        }
        match name {
          "Dyn" => {
            return Self::parse_dyn_type_expr(enum_value.extra.first(), &args, generics, strict_named_refs);
          }
          "Tuple" => {
            if args.is_empty() {
              eprintln!("[Warn] Tuple expects at least 1 element type, e.g. `Tuple Number String`");
            }
            return Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(args)));
          }
          "JsNullish" if args.len() == 1 => return Arc::new(CalcitTypeAnnotation::Nullable(args[0].clone(), NullableOrigin::JsHost)),
          "Variadic" if args.len() == 1 => return Arc::new(CalcitTypeAnnotation::Variadic(args[0].clone())),
          "List" => {
            return Arc::new(CalcitTypeAnnotation::List(
              args.first().cloned().unwrap_or_else(|| DYNAMIC_TYPE.clone()),
            ));
          }
          "Map" => {
            return Arc::new(CalcitTypeAnnotation::Map(
              args.first().cloned().unwrap_or_else(|| DYNAMIC_TYPE.clone()),
              args.get(1).cloned().unwrap_or_else(|| DYNAMIC_TYPE.clone()),
            ));
          }
          "Set" => {
            return Arc::new(CalcitTypeAnnotation::Set(
              args.first().cloned().unwrap_or_else(|| DYNAMIC_TYPE.clone()),
            ));
          }
          "Ref" => {
            let open_reason = Self::parse_ref_open_reason(enum_value.extra.get(1));
            return Arc::new(CalcitTypeAnnotation::Ref(
              args.first().cloned().unwrap_or_else(|| DYNAMIC_TYPE.clone()),
              open_reason,
            ));
          }
          "Fn" => {
            if let Some(parsed) = enum_value
              .extra
              .first()
              .and_then(|schema_form| Self::parse_fn_annotation_from_schema_form(schema_form, generics, strict_named_refs))
            {
              return parsed;
            }
          }
          _ => {}
        }
      }
      match base.as_ref() {
        CalcitTypeAnnotation::Struct(struct_def, _) => {
          return Arc::new(CalcitTypeAnnotation::Struct(struct_def.clone(), Arc::new(args)));
        }
        CalcitTypeAnnotation::Enum(enum_def, _) => {
          return Arc::new(CalcitTypeAnnotation::Enum(enum_def.clone(), Arc::new(args)));
        }
        CalcitTypeAnnotation::TypeRef(name, _) if strict_named_refs || name.contains('/') => {
          return Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), Arc::new(args)));
        }
        CalcitTypeAnnotation::AssocType(assoc_base, assoc_name, existing_args) if existing_args.is_empty() && !args.is_empty() => {
          return Arc::new(CalcitTypeAnnotation::AssocType(
            assoc_base.clone(),
            assoc_name.clone(),
            Arc::new(args),
          ));
        }
        _ if args.is_empty() && !matches!(base.as_ref(), CalcitTypeAnnotation::Dynamic) => {
          return base;
        }
        _ => {}
      }
    }

    if let Calcit::List(xs) = form {
      if let Some(Calcit::Tag(tag)) = xs.first() {
        let tag_name = tag.ref_str().trim_start_matches(':');
        if is_list_tag(tag) {
          if xs.len() > 2 {
            eprintln!("[Warn] :list expects at most 1 argument, got {}", xs.len() as i64 - 1);
          }
          if let Some(inner_form) = xs.get(1) {
            return Arc::new(CalcitTypeAnnotation::List(parse_nested(inner_form)));
          }
          return Arc::new(CalcitTypeAnnotation::List(DYNAMIC_TYPE.clone()));
        }
        if is_map_tag(tag) {
          if xs.len() > 3 {
            eprintln!("[Warn] :map expects at most 2 arguments, got {}", xs.len() as i64 - 1);
          }
          let key_type = xs.get(1).map(parse_nested).unwrap_or_else(|| DYNAMIC_TYPE.clone());
          let val_type = xs.get(2).map(parse_nested).unwrap_or_else(|| DYNAMIC_TYPE.clone());
          return Arc::new(CalcitTypeAnnotation::Map(key_type, val_type));
        }
        if is_set_tag(tag) {
          if xs.len() > 2 {
            eprintln!("[Warn] :set expects at most 1 argument, got {}", xs.len() as i64 - 1);
          }
          if let Some(inner_form) = xs.get(1) {
            return Arc::new(CalcitTypeAnnotation::Set(parse_nested(inner_form)));
          }
          return Arc::new(CalcitTypeAnnotation::Set(DYNAMIC_TYPE.clone()));
        }
        if is_ref_tag(tag) {
          if xs.len() > 3 {
            eprintln!("[Warn] :ref expects at most 2 arguments, got {}", xs.len() as i64 - 1);
          }
          let open_reason = Self::parse_ref_open_reason(xs.get(2));
          if let Some(inner_form) = xs.get(1) {
            return Arc::new(CalcitTypeAnnotation::Ref(parse_nested(inner_form), open_reason));
          }
          return Arc::new(CalcitTypeAnnotation::Ref(DYNAMIC_TYPE.clone(), open_reason));
        }
        if tag_name == "fn" {
          if let Some(schema_form) = xs.get(1)
            && let Some(parsed) = Self::parse_fn_annotation_from_schema_form(schema_form, generics, strict_named_refs)
          {
            return parsed;
          }
          if xs.len() == 1 {
            return Arc::new(CalcitTypeAnnotation::DynFn);
          }
          emit_legacy_fn_type_syntax_warning("(:fn {} ...)", form);
          return Arc::new(CalcitTypeAnnotation::DynFn);
        }
      }

      let is_enum_constructor = match xs.first() {
        Some(Calcit::Proc(CalcitProc::NativeEnum)) => true,
        Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "::" => true,
        _ => false,
      };

      if is_enum_constructor {
        if xs.len() == 3
          && let (Some(Calcit::Tag(marker)), Some(inner_form)) = (xs.get(1), xs.get(2))
          && marker.ref_str().trim_start_matches(':') == "&"
        {
          return Arc::new(CalcitTypeAnnotation::Variadic(parse_nested(inner_form)));
        }

        if let Some(Calcit::Tag(tag)) = xs.get(1) {
          let tag_name = tag.ref_str().trim_start_matches(':');
          if tag_name == "record" {
            if xs.len() < 3 {
              eprintln!("[Warn] :: :record expects struct name, got {}", xs.len() as i64 - 2);
            } else if let Some(struct_def) = resolve_struct_annotation(xs.get(2).unwrap(), xs.get(3)) {
              return Arc::new(CalcitTypeAnnotation::Struct(Arc::new(struct_def), Arc::new(vec![])));
            }
          }
          if tag_name == "tuple" {
            if xs.len() < 3 {
              eprintln!("[Warn] :: :tuple expects enum name, got {}", xs.len() as i64 - 2);
            } else if let Some(enum_def) = resolve_enum_annotation(xs.get(2).unwrap(), xs.get(3)) {
              return Arc::new(CalcitTypeAnnotation::Enum(Arc::new(enum_def), Arc::new(vec![])));
            }
          }
          if tag_name == "list" {
            if let Some(inner_form) = xs.get(2) {
              return Arc::new(CalcitTypeAnnotation::List(parse_nested(inner_form)));
            }
            return Arc::new(CalcitTypeAnnotation::List(DYNAMIC_TYPE.clone()));
          }
          if tag_name == "map" {
            let key_type = xs.get(2).map(parse_nested).unwrap_or_else(|| DYNAMIC_TYPE.clone());
            let val_type = xs.get(3).map(parse_nested).unwrap_or_else(|| DYNAMIC_TYPE.clone());
            return Arc::new(CalcitTypeAnnotation::Map(key_type, val_type));
          }
          if tag_name == "set" {
            if let Some(inner_form) = xs.get(2) {
              return Arc::new(CalcitTypeAnnotation::Set(parse_nested(inner_form)));
            }
            return Arc::new(CalcitTypeAnnotation::Set(DYNAMIC_TYPE.clone()));
          }
          if tag_name == "ref" {
            let open_reason = Self::parse_ref_open_reason(xs.get(3));
            if let Some(inner_form) = xs.get(2) {
              return Arc::new(CalcitTypeAnnotation::Ref(parse_nested(inner_form), open_reason));
            }
            return Arc::new(CalcitTypeAnnotation::Ref(DYNAMIC_TYPE.clone(), open_reason));
          }
          if tag_name == "fn" {
            if let Some(schema_form) = xs.get(2)
              && let Some(parsed) = Self::parse_fn_annotation_from_schema_form(schema_form, generics, strict_named_refs)
            {
              return parsed;
            }
            if xs.len() == 2 {
              return Arc::new(CalcitTypeAnnotation::DynFn);
            }
            emit_legacy_fn_type_syntax_warning(":: :fn $ {} ...", form);
            return Arc::new(CalcitTypeAnnotation::DynFn);
          }
        }

        if let Some(base_form) = xs.get(1) {
          let base_name = Self::canonical_type_form_name(base_form);
          if base_name == Some("Ref") {
            let inner = xs.get(2).map(parse_nested).unwrap_or_else(|| DYNAMIC_TYPE.clone());
            let open_reason = Self::parse_ref_open_reason(xs.get(3));
            if xs.len() > 4 || (xs.len() == 4 && open_reason.0.is_none()) {
              eprintln!(
                "[Warn] Ref expects 1 inner type and optional (:open <reason>), got {}",
                xs.len().saturating_sub(2)
              );
            }
            return Arc::new(CalcitTypeAnnotation::Ref(inner, open_reason));
          }
          let base = Self::parse_type_annotation_form_inner(base_form, generics, strict_named_refs);
          let args = xs
            .iter()
            .skip(2)
            .map(|item| Self::parse_type_annotation_form_inner(item, generics, strict_named_refs))
            .collect::<Vec<_>>();
          if args.is_empty() && matches!(base.as_ref(), CalcitTypeAnnotation::Numeric(_)) {
            return base;
          }
          if let Some(name) = base_name {
            if args.is_empty()
              && matches!(
                name,
                "Dynamic"
                  | "Nil"
                  | "Unit"
                  | "Bool"
                  | "Number"
                  | "String"
                  | "Symbol"
                  | "Tag"
                  | "List"
                  | "Map"
                  | "Set"
                  | "Fn"
                  | "Ref"
                  | "Buffer"
                  | "BufList"
                  | "CirruQuote"
                  | "Method"
                  | "JsObject"
                  | "FfiResource"
                  | "Any"
                  | "Record"
                  | "Struct"
                  | "Enum"
                  | "Trait"
                  | "Impl"
                  | "Syntax"
              )
            {
              return base;
            }
            match name {
              "Dyn" => {
                return Self::parse_dyn_type_expr(xs.get(2), &args, generics, strict_named_refs);
              }
              "Tuple" => {
                if args.is_empty() {
                  eprintln!("[Warn] Tuple expects at least 1 element type, e.g. `Tuple Number String`");
                }
                return Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(args)));
              }
              "JsNullish" if args.len() == 1 => {
                return Arc::new(CalcitTypeAnnotation::Nullable(args[0].clone(), NullableOrigin::JsHost));
              }
              "Variadic" if args.len() == 1 => return Arc::new(CalcitTypeAnnotation::Variadic(args[0].clone())),
              "List" => {
                return Arc::new(CalcitTypeAnnotation::List(
                  args.first().cloned().unwrap_or_else(|| DYNAMIC_TYPE.clone()),
                ));
              }
              "Map" => {
                return Arc::new(CalcitTypeAnnotation::Map(
                  args.first().cloned().unwrap_or_else(|| DYNAMIC_TYPE.clone()),
                  args.get(1).cloned().unwrap_or_else(|| DYNAMIC_TYPE.clone()),
                ));
              }
              "Set" => {
                return Arc::new(CalcitTypeAnnotation::Set(
                  args.first().cloned().unwrap_or_else(|| DYNAMIC_TYPE.clone()),
                ));
              }
              "Ref" => {
                let open_reason = Self::parse_ref_open_reason(xs.get(3));
                return Arc::new(CalcitTypeAnnotation::Ref(
                  args.first().cloned().unwrap_or_else(|| DYNAMIC_TYPE.clone()),
                  open_reason,
                ));
              }
              "Fn" => {
                if let Some(parsed) = xs
                  .get(2)
                  .and_then(|schema_form| Self::parse_fn_annotation_from_schema_form(schema_form, generics, strict_named_refs))
                {
                  return parsed;
                }
              }
              _ => {}
            }
          }
          match base.as_ref() {
            CalcitTypeAnnotation::Struct(struct_def, _) => {
              return Arc::new(CalcitTypeAnnotation::Struct(struct_def.clone(), Arc::new(args)));
            }
            CalcitTypeAnnotation::Enum(enum_def, _) => {
              return Arc::new(CalcitTypeAnnotation::Enum(enum_def.clone(), Arc::new(args)));
            }
            CalcitTypeAnnotation::TypeRef(name, _) if strict_named_refs || name.contains('/') => {
              return Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), Arc::new(args)));
            }
            CalcitTypeAnnotation::AssocType(assoc_base, assoc_name, existing_args) if existing_args.is_empty() && !args.is_empty() => {
              return Arc::new(CalcitTypeAnnotation::AssocType(
                assoc_base.clone(),
                assoc_name.clone(),
                Arc::new(args),
              ));
            }
            // In an unscoped assertion, a quoted leaf is historically parsed as a TypeVar.
            // Type variables are not higher-kinded in Calcit, so applying arguments to one is
            // unambiguously a named type application such as `(:: 'Box :number)`.
            CalcitTypeAnnotation::TypeVar(name) if !args.is_empty() => {
              return Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), Arc::new(args)));
            }
            _ => {}
          }
        }
      }
    }

    // Keep a self-referential field annotation nominal. Resolving it would
    // eagerly rebuild its struct and unfold the declaration until the process
    // exhausts its stack. Other named forms retain their existing resolution
    // behavior (notably trait references).
    if strict_named_refs
      && matches!(form, Calcit::Symbol { sym, info, .. } if sym == &info.at_def)
      && let Some(name) = Self::extract_type_ref_name(form)
    {
      return Arc::new(CalcitTypeAnnotation::TypeRef(name, Arc::new(vec![])));
    }

    if let Some(resolved) = resolve_calcit_value(form) {
      match resolved {
        Calcit::Trait(trait_def) => return Arc::new(CalcitTypeAnnotation::Trait(trait_def)),
        Calcit::StructDef(struct_def) if !strict_named_refs => {
          return Arc::new(CalcitTypeAnnotation::Struct(struct_def, Arc::new(vec![])));
        }
        Calcit::EnumDef(enum_def) if !strict_named_refs => {
          return Arc::new(CalcitTypeAnnotation::Enum(enum_def, Arc::new(vec![])));
        }
        _ => {}
      }
    }

    if let Some(name) = Self::extract_type_ref_name(form) {
      let reference = CalcitTypeAnnotation::TypeRef(name, Arc::new(vec![]));
      // Runtime assertions also read bare union names as type references.
      if strict_named_refs || reference.resolve_to_union().is_some() {
        return Arc::new(reference);
      }
    }

    Arc::new(CalcitTypeAnnotation::from_calcit(form))
  }

  pub(super) fn parse_dyn_type_expr(
    raw_target: Option<&Calcit>,
    args: &[Arc<CalcitTypeAnnotation>],
    generics: &[Arc<str>],
    strict_named_refs: bool,
  ) -> Arc<CalcitTypeAnnotation> {
    if args.len() != 1 {
      eprintln!("[Warn] Dyn expects 1 trait argument, got {}", args.len());
      return Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("Dyn"), Arc::new(args.to_vec())));
    }
    let parsed_target = &args[0];
    if let CalcitTypeAnnotation::Trait(trait_def) = parsed_target.as_ref() {
      let resolved = raw_target
        .map(|form| Self::trait_bound_with_source_ref(form, trait_def))
        .unwrap_or_else(|| trait_def.clone());
      return Arc::new(CalcitTypeAnnotation::DynTrait(resolved));
    }
    if let Some((trait_def, _)) = parsed_target.resolve_to_source_trait_with_ref() {
      return Arc::new(CalcitTypeAnnotation::DynTrait(trait_def));
    }
    if let CalcitTypeAnnotation::TypeRef(name, ref_args) = parsed_target.as_ref()
      && ref_args.is_empty()
    {
      return Arc::new(CalcitTypeAnnotation::DynTrait(Arc::new(CalcitTrait::new_reference(name))));
    }
    if !strict_named_refs
      && let CalcitTypeAnnotation::TypeVar(var) = parsed_target.as_ref()
      && !Self::generics_contains(generics, var)
      && Self::builtin_type_from_symbol_name(var).is_none()
      && Self::open_family_type(var).is_none()
    {
      let ref_name = raw_target.and_then(Self::extract_type_ref_name).unwrap_or_else(|| var.clone());
      return Arc::new(CalcitTypeAnnotation::DynTrait(Arc::new(CalcitTrait::new_reference(&ref_name))));
    }
    Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("Dyn"), Arc::new(args.to_vec())))
  }
}
