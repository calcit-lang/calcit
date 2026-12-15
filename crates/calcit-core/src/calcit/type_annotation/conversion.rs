use super::*;

impl CalcitTypeAnnotation {
  pub fn from_calcit(value: &Calcit) -> Self {
    match value {
      Calcit::Nil => Self::Dynamic,
      Calcit::Unit => Self::Unit,
      Calcit::Bool(_) => Self::Bool,
      Calcit::Number(_) => Self::Number,
      Calcit::Str(_) => Self::String,
      Calcit::Tag(tag) => {
        let tag_name = tag.ref_str().trim_start_matches(':');
        if tag_name == "dynamic" {
          Self::Dynamic
        } else if matches!(tag_name, "record" | "struct" | "enum" | "trait" | "impl") {
          Self::Custom(Arc::new(Calcit::tag(tag_name)))
        } else if let Some(builtin) = Self::builtin_type_from_tag_name(tag_name) {
          builtin
        } else {
          Self::Tag
        }
      }
      Calcit::List(_) => Self::List(DYNAMIC_TYPE.clone()),
      Calcit::Map(_) => Self::Map(DYNAMIC_TYPE.clone(), DYNAMIC_TYPE.clone()),
      Calcit::Set(_) => Self::Set(DYNAMIC_TYPE.clone()),
      Calcit::Struct(struct_value) => Self::StructValue(struct_value.struct_ref.clone()),
      Calcit::EnumDef(enum_def) => Self::EnumDef(enum_def.to_owned()),
      Calcit::StructDef(struct_def) => Self::StructDef(struct_def.to_owned()),
      Calcit::Enum(enum_value) => {
        // Check for special enum patterns
        if let Calcit::Tag(tag) = enum_value.tag.as_ref() {
          let tag_name = tag.ref_str().trim_start_matches(':');
          if tag_name == "&" && enum_value.extra.len() == 1 {
            // Variadic type: (& :type)
            return Self::Variadic(Arc::new(Self::from_calcit(&enum_value.extra[0])));
          } else if tag_name == INFERRED_NULLABLE_TAG && enum_value.extra.len() == 1 {
            // Internal transport of an inferred nil join; no schema spells it.
            return Self::Nullable(Arc::new(Self::from_calcit(&enum_value.extra[0])), NullableOrigin::Inferred);
          } else if tag_name == "js-nullish" && enum_value.extra.len() == 1 {
            return Self::Nullable(Arc::new(Self::from_calcit(&enum_value.extra[0])), NullableOrigin::JsHost);
          }
        }
        match &enum_value.sum_type {
          Some(enum_def) => Self::EnumValue(enum_def.clone()),
          None => Self::Dynamic,
        }
      }
      Calcit::Fn { info, .. } => Self::from_calcit_fn(info),
      Calcit::Import(import) => Self::from_import(import, Self::from_calcit).unwrap_or(Self::Dynamic),
      Calcit::Proc(proc) => {
        if let Some(signature) = proc.get_type_signature() {
          Self::from_proc_parts(signature.arg_types.clone(), signature.return_type.clone(), proc.arity())
        } else {
          Self::Dynamic
        }
      }
      Calcit::Ref(_, _) => Self::Ref(DYNAMIC_TYPE.clone(), FnOpenReasonNote(None)),
      Calcit::Symbol { .. } => Self::Symbol,
      Calcit::Buffer(_) => Self::Buffer,
      Calcit::BufList(_) => Self::BufList,
      Calcit::CirruQuote(_) => Self::CirruQuote,
      Calcit::AnyBox(_) => Self::Any,
      Calcit::AnyRef(reference) if is_native_ffi_resource_ref(reference) => Self::FfiResource,
      Calcit::Method(_, crate::calcit::MethodKind::Invoke(_)) => Self::Method,
      Calcit::Trait(trait_def) => Self::Trait(trait_def.to_owned()),
      Calcit::DynTrait(dyn_trait) => Self::DynTrait(dyn_trait.trait_def.to_owned()),
      other => Self::Custom(Arc::new(other.to_owned())),
    }
  }

  pub fn from_tag_name(name: &str) -> Self {
    let tag_name = name.trim_start_matches(':');
    if tag_name == "dynamic" {
      Self::Dynamic
    } else {
      Self::builtin_type_from_tag_name(tag_name)
        .or_else(|| Self::builtin_type_from_symbol_name(tag_name))
        .unwrap_or_else(|| Self::Tag)
    }
  }

  pub fn from_function_parts(arg_types: Vec<Arc<CalcitTypeAnnotation>>, return_type: Arc<CalcitTypeAnnotation>) -> Self {
    let mut fixed_arg_types = arg_types;
    let rest_type = fixed_arg_types.last().and_then(|last| match last.as_ref() {
      Self::Variadic(inner) => Some(inner.clone()),
      _ => None,
    });
    if rest_type.is_some() {
      fixed_arg_types.pop();
    }
    Self::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: fixed_arg_types,
      return_type,
      fn_kind: SchemaKind::Fn,
      rest_type,
      features: Arc::new(HashSet::new()),
    }))
  }

  /// Proc inputs implicitly quantify their type variables. A return-only
  /// placeholder is resolved by intrinsic inference, not selected by callers.
  /// Ordinary function parts may instead capture rigid caller variables.
  pub fn from_proc_parts(
    arg_types: Vec<Arc<CalcitTypeAnnotation>>,
    return_type: Arc<CalcitTypeAnnotation>,
    runtime_arity: Option<super::ProcArity>,
  ) -> Self {
    let mut generics = type_variable_names(&arg_types).into_iter().collect::<Vec<_>>();
    generics.sort();
    let Self::Fn(signature) = Self::from_function_parts(arg_types, return_type) else {
      unreachable!()
    };
    let mut signature = signature.as_ref().clone();
    signature.generics = Arc::new(generics);
    signature.runtime_arity = runtime_arity;
    Self::Fn(Arc::new(signature))
  }

  /// Preserve the complete callable schema carried by a runtime function.
  pub fn from_calcit_fn(info: &CalcitFn) -> Self {
    let mut fixed_arg_types = info.arg_types.clone();
    let trailing_rest = fixed_arg_types.last().and_then(|last| match last.as_ref() {
      Self::Variadic(inner) => Some(inner.clone()),
      _ => None,
    });
    if trailing_rest.is_some() {
      fixed_arg_types.pop();
    }
    let shape = info.call_shape;
    // The rest binding stores a List; it is not a required call argument.
    let required = if shape.has_rest() {
      shape.param_len().saturating_sub(1 + info.args.marked_optional_count())
    } else {
      shape.param_len().saturating_sub(shape.trailing_optionals())
    };
    Self::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: Some(super::ProcArity {
        min: required,
        max: (!shape.has_rest()).then_some(shape.param_len()),
      }),
      generics: info.generics.clone(),
      where_bounds: info.where_bounds.clone(),
      arg_types: fixed_arg_types,
      return_type: info.return_type.clone(),
      fn_kind: SchemaKind::Fn,
      rest_type: info.rest_type.clone().or(trailing_rest),
      features: Arc::new(HashSet::new()),
    }))
  }

  pub(super) fn from_import<T>(import: &CalcitImport, classify: impl FnOnce(&Calcit) -> T) -> Option<T> {
    let mut short_circuit = false;
    let mut pushed = false;

    IMPORT_RESOLUTION_STACK.with(|stack| {
      let mut stack = stack.borrow_mut();
      if stack
        .iter()
        .any(|(ns, def)| ns.as_ref() == import.ns.as_ref() && def.as_ref() == import.def.as_ref())
      {
        short_circuit = true;
      } else {
        stack.push((import.ns.clone(), import.def.clone()));
        pushed = true;
      }
    });

    if short_circuit {
      return None;
    }

    let resolved = lookup_runtime_ready_registered(import.ns.as_ref(), import.def.as_ref())
      .or_else(|| lookup_def_code_registered(import.ns.as_ref(), import.def.as_ref()))
      .map(|value| classify(&value));

    if pushed {
      IMPORT_RESOLUTION_STACK.with(|stack| {
        let mut stack = stack.borrow_mut();
        let _ = stack.pop();
      });
    }

    resolved
  }

  pub(super) fn make_symbol(name: &str) -> Calcit {
    Calcit::Symbol {
      sym: Arc::from(name),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from(CORE_NS),
        at_def: Arc::from("type-annotation"),
      }),
      location: None,
    }
  }

  pub(super) fn quote_symbol(name: &Arc<str>) -> Calcit {
    Calcit::List(Arc::new(CalcitList::from(&[
      Calcit::Syntax(CalcitSyntax::Quote, Arc::from(CORE_NS)),
      Calcit::Symbol {
        sym: name.to_owned(),
        info: Arc::new(CalcitSymbolInfo {
          at_ns: Arc::from(CORE_NS),
          at_def: Arc::from("type-annotation"),
        }),
        location: None,
      },
    ])))
  }

  pub fn to_calcit(&self) -> Calcit {
    if let Some(tag) = self.builtin_tag_name() {
      return Calcit::Tag(EdnTag::from(tag));
    }

    match self {
      Self::Fn(_) => Calcit::Tag(EdnTag::from("fn")),
      Self::Variadic(inner) => Calcit::Enum(CalcitEnumValue {
        tag: Arc::new(Calcit::Tag(EdnTag::from("&"))),
        extra: vec![inner.to_calcit()].into(),
        sum_type: None,
      }),
      Self::Custom(value) => value.as_ref().to_owned(),
      Self::Nullable(inner, NullableOrigin::Inferred) => Calcit::Enum(CalcitEnumValue {
        tag: Arc::new(Calcit::Tag(EdnTag::from(INFERRED_NULLABLE_TAG))),
        extra: vec![inner.to_calcit()].into(),
        sum_type: None,
      }),
      Self::Nullable(inner, NullableOrigin::JsHost) => Calcit::Enum(CalcitEnumValue {
        tag: Arc::new(Calcit::Tag(EdnTag::from("js-nullish"))),
        extra: vec![inner.to_calcit()].into(),
        sum_type: None,
      }),
      Self::Struct(struct_def, args) => {
        if args.is_empty() {
          Calcit::StructDef(struct_def.clone())
        } else {
          let mut items = Vec::with_capacity(args.len() + 2);
          items.push(Self::make_symbol("::"));
          if let Some(definition_ref) = &struct_def.definition_ref {
            items.push(Self::quote_symbol(definition_ref));
          } else {
            items.push(Self::make_symbol(struct_def.name.ref_str().trim_start_matches(':')));
          }
          for arg in args.iter() {
            items.push(arg.to_calcit());
          }
          Calcit::List(Arc::new(CalcitList::from(items.as_slice())))
        }
      }
      Self::TypeVar(name) => Self::quote_symbol(&Arc::from(source_type_variable(name))),
      Self::TypeRef(name, args) => {
        if args.is_empty() {
          Self::quote_symbol(name)
        } else {
          let mut items = Vec::with_capacity(args.len() + 2);
          items.push(Self::make_symbol("::"));
          items.push(Self::quote_symbol(name));
          for arg in args.iter() {
            items.push(arg.to_calcit());
          }
          Calcit::List(Arc::new(CalcitList::from(items.as_slice())))
        }
      }
      Self::Enum(enum_def, args) => {
        if args.is_empty() {
          Calcit::EnumDef(enum_def.clone())
        } else {
          let mut items = Vec::with_capacity(args.len() + 2);
          items.push(Self::make_symbol("::"));
          if let Some(definition_ref) = enum_def.definition_ref() {
            items.push(Self::quote_symbol(definition_ref));
          } else {
            items.push(Self::make_symbol(enum_def.name().ref_str().trim_start_matches(':')));
          }
          for arg in args.iter() {
            items.push(arg.to_calcit());
          }
          Calcit::List(Arc::new(CalcitList::from(items.as_slice())))
        }
      }
      Self::StructDef(struct_def) => Calcit::StructDef(struct_def.clone()),
      Self::EnumDef(enum_def) => Calcit::EnumDef(enum_def.clone()),
      Self::Trait(trait_def) => Calcit::Trait(trait_def.clone()),
      Self::DynTrait(trait_def) => Calcit::Enum(CalcitEnumValue {
        tag: Arc::new(Calcit::Tag(EdnTag::from("Dyn"))),
        extra: vec![Self::quote_symbol(trait_def.definition_ref.as_ref().unwrap_or(&trait_def.name.0))].into(),
        sum_type: None,
      }),
      Self::TraitSet(_) => Calcit::Nil,
      Self::AssocType(base, assoc) => Self::quote_symbol(&Arc::from(format!(
        "{}::{}",
        base.to_brief_string().trim_start_matches('\''),
        assoc.ref_str()
      ))),
      Self::Syntax(_) => Self::quote_symbol(&Arc::from("Syntax")),
      Self::Dynamic => Calcit::Tag(EdnTag::from("dynamic")),
      _ => Calcit::Nil,
    }
  }

  /// Preserve source-backed nominal identity in generated callable metadata.
  /// A hint is parsed again after lowering, possibly in another lexical scope.
  pub(super) fn for_source_schema(annotation: &Arc<Self>) -> Arc<Self> {
    let mapped = Self::for_source_schema;
    let arguments = |values: &Arc<Vec<Arc<Self>>>| Arc::new(values.iter().map(mapped).collect::<Vec<_>>());
    let rewritten = match annotation.as_ref() {
      Self::Struct(definition, args) => match &definition.definition_ref {
        Some(owner) => Self::TypeRef(owner.clone(), arguments(args)),
        None => Self::Struct(definition.clone(), arguments(args)),
      },
      Self::StructValue(definition) => definition.definition_ref.as_ref().map_or_else(
        || annotation.as_ref().clone(),
        |owner| Self::TypeRef(owner.clone(), Arc::new(vec![])),
      ),
      Self::Enum(definition, args) => match definition.definition_ref() {
        Some(owner) => Self::TypeRef(owner.clone(), arguments(args)),
        None => Self::Enum(definition.clone(), arguments(args)),
      },
      Self::EnumValue(definition) => definition.definition_ref().map_or_else(
        || annotation.as_ref().clone(),
        |owner| Self::TypeRef(owner.clone(), Arc::new(vec![])),
      ),
      Self::TypeRef(name, args) => Self::TypeRef(name.clone(), arguments(args)),
      Self::AssocType(base, assoc) => Self::AssocType(mapped(base), assoc.clone()),
      Self::List(inner) => Self::List(mapped(inner)),
      Self::Tuple(items) => Self::Tuple(arguments(items)),
      Self::Map(key, value) => Self::Map(mapped(key), mapped(value)),
      Self::Set(inner) => Self::Set(mapped(inner)),
      Self::Ref(inner, open_reason) => Self::Ref(mapped(inner), *open_reason),
      Self::Nullable(inner, origin) => Self::Nullable(mapped(inner), *origin),
      Self::Variadic(inner) => Self::Variadic(mapped(inner)),
      Self::Fn(signature) => {
        let mut signature = signature.as_ref().clone();
        signature.arg_types = signature.arg_types.iter().map(mapped).collect();
        signature.return_type = mapped(&signature.return_type);
        signature.guard = signature.guard.as_ref().map(mapped);
        signature.rest_type = signature.rest_type.as_ref().map(mapped);
        if !signature.cases.is_empty() {
          signature.cases = Arc::new(
            signature
              .cases
              .iter()
              .map(|case| match mapped(&Arc::new(Self::Fn(case.clone()))).as_ref() {
                Self::Fn(updated) => updated.clone(),
                _ => case.clone(),
              })
              .collect(),
          );
        }
        Self::Fn(Arc::new(signature))
      }
      Self::Syntax(form) => match form.as_ref() {
        MacroSyntaxType::Expr(inner) => Self::Syntax(Arc::new(MacroSyntaxType::Expr(mapped(inner)))),
        _ => return annotation.clone(),
      },
      _ => return annotation.clone(),
    };
    Arc::new(rewritten)
  }

  /// Convert this type annotation to its [`Edn`] representation for schema serialization.
  /// This is the inverse of `parse_fn_schema_from_edn` + `edn_type_to_calcit` + `parse_type_annotation_form`.
  pub fn to_type_edn(&self) -> Edn {
    if let Some(name) = self.open_family_name() {
      return Edn::Symbol(Arc::from(name));
    }
    match self {
      Self::Never => Edn::Tag(EdnTag::from("never")),
      // Simple builtin scalars
      Self::Dynamic => Edn::Symbol(Arc::from("Dynamic")),
      Self::Nil => Edn::Symbol(Arc::from("Nil")),
      Self::Unit => Edn::Symbol(Arc::from("Unit")),
      Self::Bool => Edn::Symbol(Arc::from("Bool")),
      Self::Number => Edn::Symbol(Arc::from("Number")),
      Self::Numeric(kind) => Edn::Symbol(Arc::from(kind.canonical_name())),
      Self::String => Edn::Symbol(Arc::from("String")),
      Self::Symbol => Edn::Symbol(Arc::from("Symbol")),
      Self::Tag => Edn::Symbol(Arc::from("Tag")),
      Self::DynFn => Edn::Symbol(Arc::from("Fn")),
      Self::Method => Edn::Symbol(Arc::from("Method")),
      Self::Buffer => Edn::Symbol(Arc::from("Buffer")),
      Self::BufList => Edn::Symbol(Arc::from("BufList")),
      Self::CirruQuote => Edn::Symbol(Arc::from("CirruQuote")),
      Self::JsObject => Edn::Symbol(Arc::from("JsObject")),
      Self::FfiResource => Edn::Symbol(Arc::from("FfiResource")),
      Self::Any => Edn::Symbol(Arc::from("Any")),
      // TypeVar: source syntax uses `'T`, while Cirru EDN stores that as `Edn::Symbol("T")`.
      Self::TypeVar(name) => Edn::Symbol(Arc::from(source_type_variable(name).trim_start_matches('\''))),
      Self::TypeRef(name, args) => {
        if args.is_empty() {
          Edn::Symbol(Arc::from(name.trim_start_matches('\'')))
        } else {
          Edn::enum_value(name.trim_start_matches('\''), args.iter().map(|arg| arg.to_type_edn()).collect())
        }
      }
      // Bare containers share DYNAMIC_TYPE for their omitted arguments. An
      // explicitly written Dynamic is a distinct Arc and must round-trip.
      Self::List(inner) => {
        if Arc::ptr_eq(inner, &DYNAMIC_TYPE) {
          Edn::Symbol(Arc::from("List"))
        } else {
          Edn::enum_value("List", vec![inner.to_type_edn()])
        }
      }
      Self::Tuple(items) => Edn::enum_value("Tuple", items.iter().map(|item| item.to_type_edn()).collect()),
      Self::Map(k, v) => {
        if Arc::ptr_eq(k, &DYNAMIC_TYPE) && Arc::ptr_eq(v, &DYNAMIC_TYPE) {
          Edn::Symbol(Arc::from("Map"))
        } else {
          Edn::enum_value("Map", vec![k.to_type_edn(), v.to_type_edn()])
        }
      }
      Self::Set(inner) => {
        if Arc::ptr_eq(inner, &DYNAMIC_TYPE) {
          Edn::Symbol(Arc::from("Set"))
        } else {
          Edn::enum_value("Set", vec![inner.to_type_edn()])
        }
      }
      Self::Ref(inner, open_reason) => {
        if let Some(reason) = open_reason.0 {
          let mut meta = EdnMapView::default();
          meta.0.insert(Edn::tag("open"), Edn::tag(reason.as_str()));
          Edn::enum_value("Ref", vec![inner.to_type_edn(), Edn::Map(meta)])
        } else if Arc::ptr_eq(inner, &DYNAMIC_TYPE) {
          Edn::Symbol(Arc::from("Ref"))
        } else {
          Edn::enum_value("Ref", vec![inner.to_type_edn()])
        }
      }
      Self::Nullable(inner, NullableOrigin::Inferred) => Edn::enum_value("NilJoin", vec![inner.to_type_edn()]),
      Self::Nullable(inner, NullableOrigin::JsHost) => Edn::enum_value("JsNullish", vec![inner.to_type_edn()]),
      Self::Variadic(inner) => Edn::enum_value("Variadic", vec![inner.to_type_edn()]),
      Self::Fn(fn_annot) => Edn::enum_value("Fn", vec![fn_annot.to_inline_type_schema_edn()]),
      Self::Struct(s, args) => {
        // A resolved declaration must retain the same identity as its TypeRef.
        let name = s
          .definition_ref
          .as_deref()
          .unwrap_or_else(|| s.name.ref_str().trim_start_matches(':'));
        if args.is_empty() {
          Edn::Symbol(Arc::from(name))
        } else {
          let mut items = vec![Edn::Symbol(Arc::from("::"))];
          items.push(Edn::Symbol(Arc::from(name)));
          for arg in args.iter() {
            items.push(arg.to_type_edn());
          }
          Edn::List(EdnListView(items))
        }
      }
      // Custom Calcit values – do a best-effort Calcit→Edn conversion.
      Self::Custom(value) if matches!(value.as_ref(), Calcit::Tag(tag) if Self::canonical_type_symbol_name(tag.ref_str()).is_some()) => {
        let Calcit::Tag(tag) = value.as_ref() else { unreachable!() };
        Edn::Symbol(Arc::from(
          Self::canonical_type_symbol_name(tag.ref_str()).expect("known canonical type symbol"),
        ))
      }
      Self::Custom(value) if matches!(value.as_ref(), Calcit::Trait(_)) => Edn::Symbol(Arc::from("Trait")),
      Self::Custom(value) => calcit_type_to_edn(value.as_ref()),
      Self::Enum(e, args) => {
        if args.is_empty() {
          Edn::Symbol(Arc::from(e.name().ref_str()))
        } else {
          let mut items = Vec::with_capacity(args.len() + 2);
          items.push(Edn::Symbol(Arc::from("::")));
          let name = e
            .definition_ref()
            .map(AsRef::as_ref)
            .unwrap_or_else(|| e.name().ref_str().trim_start_matches(':'));
          items.push(Edn::Symbol(Arc::from(name)));
          for arg in args.iter() {
            items.push(arg.to_type_edn());
          }
          Edn::List(EdnListView(items))
        }
      }
      // Unapplied nominal values and traits use their names as symbols.
      Self::StructDef(_) => Edn::Symbol(Arc::from("StructDef")),
      Self::EnumDef(_) => Edn::Symbol(Arc::from("EnumDef")),
      Self::StructValue(struct_def) => Edn::Symbol(Arc::from(
        struct_def.definition_ref.as_deref().unwrap_or_else(|| struct_def.name.ref_str()),
      )),
      Self::EnumValue(enum_def) => Edn::Symbol(Arc::from(enum_def.name().ref_str())),
      Self::Trait(trait_def) => Edn::Symbol(Arc::from(trait_def.name.ref_str())),
      Self::DynTrait(trait_def) => Edn::enum_value(
        "Dyn",
        vec![Edn::Symbol(Arc::from(
          trait_def.definition_ref.as_deref().unwrap_or_else(|| trait_def.name.ref_str()),
        ))],
      ),
      Self::TypeSlot(name) => Edn::Symbol(Arc::from(format!("*{name}"))),
      Self::AssocType(base, assoc) => Edn::Symbol(Arc::from(format!(
        "{}::{}",
        base.to_brief_string().trim_start_matches('\''),
        assoc.ref_str()
      ))),
      Self::Syntax(contract) => match contract.as_ref() {
        MacroSyntaxType::Syntax => Edn::Symbol(Arc::from("Syntax")),
        MacroSyntaxType::SyntaxSymbol => Edn::Symbol(Arc::from("SyntaxSymbol")),
        MacroSyntaxType::SyntaxList => Edn::Symbol(Arc::from("SyntaxList")),
        MacroSyntaxType::Expr(inner) => Edn::enum_value("Expr", vec![inner.to_type_edn()]),
      },
      // Anything else falls back to dynamic
      _ => Edn::Symbol(Arc::from("Dynamic")),
    }
  }

  /// Concrete metadata is distinct from the capability of an implemented value.
  pub(crate) fn as_trait_definition(&self) -> Option<&CalcitTrait> {
    match self {
      Self::Custom(value) => match value.as_ref() {
        Calcit::Trait(definition) => Some(definition),
        _ => None,
      },
      _ => None,
    }
  }

  pub fn as_enum(&self) -> Option<&CalcitEnumDef> {
    match self {
      Self::EnumValue(enum_def) => Some(enum_def),
      Self::Enum(enum_def, _) => Some(enum_def),
      Self::Nullable(inner, NullableOrigin::Inferred) => inner.as_enum(),
      _ => None,
    }
  }

  pub fn as_struct(&self) -> Option<&CalcitStructDef> {
    match self {
      Self::StructValue(struct_def) => Some(struct_def),
      Self::Struct(struct_def, _) => Some(struct_def),
      Self::Custom(value) => match value.as_ref() {
        Calcit::Struct(struct_value) => Some(struct_value.struct_ref.as_ref()),
        Calcit::StructDef(struct_def) => Some(struct_def),
        _ => None,
      },
      Self::Nullable(inner, NullableOrigin::Inferred) => inner.as_struct(),
      _ => None,
    }
  }

  pub fn as_fn(&self) -> Option<&CalcitFnTypeAnnotation> {
    match self {
      Self::Fn(fn_annot) => Some(fn_annot.as_ref()),
      Self::Nullable(inner, NullableOrigin::Inferred) => inner.as_fn(),
      _ => None,
    }
  }

  pub fn as_function(&self) -> Option<&CalcitFnTypeAnnotation> {
    match self {
      Self::Fn(signature) => Some(signature.as_ref()),
      Self::Nullable(inner, NullableOrigin::Inferred) => inner.as_function(),
      _ => None,
    }
  }

  pub fn describe(&self) -> String {
    let mut remaining = 128;
    self.describe_bounded(0, &mut remaining)
  }

  pub(super) fn describe_bounded(&self, depth: usize, remaining: &mut usize) -> String {
    if depth >= TYPE_DIAGNOSTIC_DEPTH_LIMIT || *remaining == 0 {
      return "…".to_owned();
    }
    *remaining -= 1;
    match self {
      Self::List(inner) => {
        if matches!(inner.as_ref(), Self::Dynamic) {
          return "list".to_string();
        }
        return format!("list<{}>", inner.describe_bounded(depth + 1, remaining));
      }
      Self::Map(k, v) => {
        if matches!(k.as_ref(), Self::Dynamic) && matches!(v.as_ref(), Self::Dynamic) {
          return "map".to_string();
        }
        return format!(
          "map<{}, {}>",
          k.describe_bounded(depth + 1, remaining),
          v.describe_bounded(depth + 1, remaining)
        );
      }
      Self::Set(inner) => {
        if matches!(inner.as_ref(), Self::Dynamic) {
          return "set".to_string();
        }
        return format!("set<{}>", inner.describe_bounded(depth + 1, remaining));
      }
      Self::Ref(inner, open_reason) => {
        if let Some(reason) = open_reason.0 {
          return format!("ref<{} (:open :{})>", inner.describe_bounded(depth + 1, remaining), reason.as_str());
        }
        if matches!(inner.as_ref(), Self::Dynamic) {
          return "ref".to_string();
        }
        return format!("ref<{}>", inner.describe_bounded(depth + 1, remaining));
      }
      Self::Tuple(items) => {
        let rendered = render_bounded_type_list(items, depth + 1, remaining, CalcitTypeAnnotation::describe_bounded);
        return format!("tuple<{rendered}>");
      }
      _ => {}
    }

    if let Some(tag) = self.builtin_tag_name() {
      return tag.to_string();
    }

    match self {
      Self::Fn(signature) => signature.describe_bounded(depth + 1, remaining),
      Self::Macro(_) => "macro-signature".to_owned(),
      Self::Syntax(contract) => match contract.as_ref() {
        MacroSyntaxType::Syntax => "syntax".to_owned(),
        MacroSyntaxType::SyntaxSymbol => "syntax-symbol".to_owned(),
        MacroSyntaxType::SyntaxList => "syntax-list".to_owned(),
        MacroSyntaxType::Expr(semantic) => format!("syntax-expr<{}>", semantic.describe_bounded(depth + 1, remaining)),
      },
      Self::Variadic(inner) => format!("variadic {}", inner.describe_bounded(depth + 1, remaining)),
      Self::Custom(_) => "custom".to_string(),
      Self::Nullable(inner, NullableOrigin::Inferred) => format!("optional<{}>", inner.describe_bounded(depth + 1, remaining)),
      Self::Nullable(inner, NullableOrigin::JsHost) => format!("js-nullish<{}>", inner.describe_bounded(depth + 1, remaining)),
      Self::Struct(base, args) => {
        if args.is_empty() {
          format!("struct {}", base.name)
        } else {
          let rendered = render_bounded_type_list(args, depth + 1, remaining, CalcitTypeAnnotation::describe_bounded);
          format!("struct {}<{}>", base.name, rendered)
        }
      }
      Self::TypeVar(name) => format!("'{}", source_type_variable(name)),
      Self::TypeRef(name, args) => {
        if args.is_empty() {
          format!("type {name}")
        } else {
          let rendered = render_bounded_type_list(args, depth + 1, remaining, CalcitTypeAnnotation::describe_bounded);
          format!("type {name}<{rendered}>")
        }
      }
      Self::Enum(enum_def, args) => {
        if args.is_empty() {
          format!("enum {}", enum_def.name())
        } else {
          let rendered = render_bounded_type_list(args, depth + 1, remaining, CalcitTypeAnnotation::describe_bounded);
          format!("enum {}<{}>", enum_def.name(), rendered)
        }
      }
      Self::StructDef(struct_def) => format!("struct-def {}", struct_def.name),
      Self::EnumDef(enum_def) => format!("enum-def {}", enum_def.name()),
      Self::StructValue(struct_def) => format!("struct {}", struct_def.name),
      Self::EnumValue(enum_def) => format!("enum {}", enum_def.name()),
      Self::DynTrait(trait_def) => format!("dyn {}", trait_def.name),
      Self::Dynamic => "dynamic".to_string(),
      Self::TypeSlot(name) => format!("type-slot({name})"),
      Self::AssocType(base, assoc) => format!("{}::{}", base.describe_bounded(depth + 1, remaining), assoc.ref_str()),
      _ => "unknown".to_string(),
    }
  }

  pub(super) fn variant_order(&self) -> u8 {
    match self {
      Self::Never => 37,
      Self::Bool => 1,
      Self::Number => 2,
      Self::Numeric(_) => 3,
      Self::String => 4,
      Self::Symbol => 5,
      Self::Tag => 6,
      Self::List(_) => 7,
      Self::Map(_, _) => 8,
      Self::DynFn => 9,
      Self::Ref(_, _) => 10,
      Self::Buffer => 11,
      Self::BufList => 39,
      Self::Method => 40,
      Self::CirruQuote => 12,
      Self::StructValue(_) => 13,
      Self::EnumValue(_) => 14,
      Self::Fn(_) => 16,
      Self::Set(_) => 17,
      Self::Variadic(_) => 18,
      Self::Custom(_) => 19,
      Self::Nullable(_, NullableOrigin::Inferred) => 20,
      Self::Nullable(_, NullableOrigin::JsHost) => 21,
      Self::Dynamic => 22,
      Self::TypeVar(_) => 23,
      Self::TypeRef(_, _) => 24,
      Self::Struct(_, _) => 25,
      Self::Enum(_, _) => 26,
      Self::Trait(_) => 27,
      Self::TraitSet(_) => 28,
      Self::DynTrait(_) => 43,
      Self::Nil => 29,
      Self::Unit => 30,
      Self::JsObject => 31,
      Self::FfiResource => 41,
      Self::Any => 42,
      Self::TypeSlot(_) => 32,
      Self::AssocType(_, _) => 44,
      Self::StructDef(_) => 33,
      Self::EnumDef(_) => 34,
      Self::Macro(_) => 35,
      Self::Syntax(_) => 36,
      Self::Tuple(_) => 38,
    }
  }
}
