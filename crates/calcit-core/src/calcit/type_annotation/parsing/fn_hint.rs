use super::super::*;

impl CalcitTypeAnnotation {
  pub(in crate::calcit::type_annotation) fn collect_malformed_fn_schema_values(form: &Calcit) -> Vec<&Calcit> {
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

  pub(in crate::calcit::type_annotation) fn infer_malformed_fn_schema(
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

  pub(in crate::calcit::type_annotation) fn parse_fn_features_from_form(form: Option<&Calcit>) -> Arc<HashSet<EdnTag>> {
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
  pub(in crate::calcit::type_annotation) fn resolve_fn_type_alias_from_hint_payload(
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
      Some(ns) => type_refs::qualify_namespace_type_refs(parsed, ns),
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

  pub(in crate::calcit::type_annotation) fn parse_fn_annotation_from_schema_form(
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

  pub(in crate::calcit::type_annotation) fn checked_hint_signature(form: &Calcit) -> Option<Arc<CalcitFnTypeAnnotation>> {
    let Calcit::List(items) = form else { return None };
    if let CalcitCallKind::TypedFnHint(signature, _) = items.call_kind() {
      Some(signature.clone())
    } else {
      None
    }
  }

  /// Retained defaults are not declarations of fields absent from the source.
  pub(in crate::calcit::type_annotation) fn checked_hint_signature_field(
    form: &Calcit,
    field: &str,
  ) -> Option<Arc<CalcitFnTypeAnnotation>> {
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

  pub(in crate::calcit::type_annotation) fn source_surrounding_fn_signature(
    source: &Calcit,
    generics: &[Arc<str>],
  ) -> Option<Arc<CalcitFnTypeAnnotation>> {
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

  pub(in crate::calcit::type_annotation) fn surrounding_fn_binder_correspondence(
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
}
