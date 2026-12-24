use super::super::*;

impl CalcitTypeAnnotation {
  /// Convert a type-annotation [`Edn`] value into its equivalent [`Calcit`] form so that
  /// [`Self::parse_type_annotation_form`] can be reused without duplicating its logic.
  /// Only the variants that appear inside schema type expressions need to be handled:
  /// Preserve nested schema metadata as well as type expressions.
  pub(crate) fn edn_type_to_calcit(form: &Edn) -> Calcit {
    Self::edn_type_to_calcit_in_ns(form, CORE_NS)
  }

  /// Convert an EDN schema expression without attaching an implicit namespace,
  /// so Snapshot loading never depends on mutable global `PROGRAM_CODE_DATA`.
  pub(crate) fn edn_type_to_unscoped_calcit(form: &Edn) -> Calcit {
    Self::edn_type_to_calcit_in_ns(form, "")
  }

  fn edn_type_to_calcit_in_ns(form: &Edn, default_ns: &str) -> Calcit {
    match form {
      Edn::Nil => Calcit::Nil,
      Edn::Bool(value) => Calcit::Bool(*value),
      Edn::Tag(t) => Calcit::Tag(t.clone()),
      Edn::Str(s) => Calcit::Str(s.clone()),
      Edn::Symbol(s) => Calcit::Symbol {
        sym: s.clone(),
        info: Arc::new(CalcitSymbolInfo {
          at_ns: Arc::from(default_ns),
          at_def: Arc::from("type-annotation"),
        }),
        location: None,
      },
      Edn::List(xs) => {
        let items: Vec<Calcit> = xs.0.iter().map(|x| Self::edn_type_to_calcit_in_ns(x, default_ns)).collect();
        Calcit::List(Arc::new(CalcitList::from(items.as_slice())))
      }
      Edn::Set(xs) => Calcit::Set(xs.0.iter().map(|x| Self::edn_type_to_calcit_in_ns(x, default_ns)).collect()),
      Edn::Map(xs) => {
        let mut ys = rpds::HashTrieMap::new_sync();
        for (k, v) in &xs.0 {
          ys.insert_mut(
            Self::edn_type_to_calcit_in_ns(k, default_ns),
            Self::edn_type_to_calcit_in_ns(v, default_ns),
          );
        }
        Calcit::Map(ys)
      }
      Edn::Enum(view) => Calcit::Enum(CalcitEnumValue {
        tag: Arc::new(Self::edn_type_to_calcit_in_ns(&Edn::Symbol(view.variant.clone()), default_ns)),
        extra: view
          .extra
          .iter()
          .map(|x| Self::edn_type_to_calcit_in_ns(x, default_ns))
          .collect::<Vec<_>>()
          .into(),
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
    Self::parse_type_annotation_form_inner(&Self::edn_type_to_unscoped_calcit(form), &[], true)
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
          .map(|x| Self::parse_type_annotation_form_with_generics(&Self::edn_type_to_unscoped_calcit(x), generics.as_slice()))
          .collect()
      })
      .unwrap_or_default();

    let return_type = map
      .tag_get("return")
      .map(|v| Self::parse_type_annotation_form_with_generics(&Self::edn_type_to_unscoped_calcit(v), generics.as_slice()))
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
      .map(|v| Self::parse_type_annotation_form_with_generics(&Self::edn_type_to_unscoped_calcit(v), generics.as_slice()));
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
              .filter_map(|item| {
                match Self::parse_type_annotation_form_with_generics(&Self::edn_type_to_unscoped_calcit(item), &[]).as_ref() {
                  CalcitTypeAnnotation::Fn(signature) => Some(signature.clone()),
                  _ => None,
                }
              })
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
        .map(|value| Self::parse_type_annotation_form_with_generics(&Self::edn_type_to_unscoped_calcit(value), generics.as_slice())),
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

  pub(in crate::calcit::type_annotation) fn parse_generics_list(form: &Calcit) -> Option<Vec<Arc<str>>> {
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
}
