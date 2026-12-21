use super::super::*;

impl CalcitTypeAnnotation {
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

  fn parse_tagged_container_or_fn_form(
    tag: &EdnTag,
    raw_args: &[&Calcit],
    form: &Calcit,
    legacy_fn_hint: &str,
    warn_arity: bool,
    generics: &[Arc<str>],
    strict_named_refs: bool,
  ) -> Option<Arc<CalcitTypeAnnotation>> {
    let parse_nested = |item: &&Calcit| Self::parse_type_annotation_form_inner(item, generics, strict_named_refs);
    match tag.ref_str().trim_start_matches(':') {
      "list" => {
        if warn_arity && raw_args.len() > 1 {
          eprintln!("[Warn] :list expects at most 1 argument, got {}", raw_args.len());
        }
        Some(Arc::new(CalcitTypeAnnotation::List(
          raw_args.first().map(parse_nested).unwrap_or_else(|| DYNAMIC_TYPE.clone()),
        )))
      }
      "map" => {
        if warn_arity && raw_args.len() > 2 {
          eprintln!("[Warn] :map expects at most 2 arguments, got {}", raw_args.len());
        }
        let key_type = raw_args.first().map(parse_nested).unwrap_or_else(|| DYNAMIC_TYPE.clone());
        let val_type = raw_args.get(1).map(parse_nested).unwrap_or_else(|| DYNAMIC_TYPE.clone());
        Some(Arc::new(CalcitTypeAnnotation::Map(key_type, val_type)))
      }
      "set" => {
        if warn_arity && raw_args.len() > 1 {
          eprintln!("[Warn] :set expects at most 1 argument, got {}", raw_args.len());
        }
        Some(Arc::new(CalcitTypeAnnotation::Set(
          raw_args.first().map(parse_nested).unwrap_or_else(|| DYNAMIC_TYPE.clone()),
        )))
      }
      "ref" => {
        if warn_arity && raw_args.len() > 2 {
          eprintln!("[Warn] :ref expects at most 2 arguments, got {}", raw_args.len());
        }
        let open_reason = Self::parse_ref_open_reason(raw_args.get(1).copied());
        Some(Arc::new(CalcitTypeAnnotation::Ref(
          raw_args.first().map(parse_nested).unwrap_or_else(|| DYNAMIC_TYPE.clone()),
          open_reason,
        )))
      }
      "buf-list" => {
        if warn_arity && raw_args.len() > 1 {
          eprintln!("[Warn] :buf-list expects at most 1 argument, got {}", raw_args.len());
        }
        Some(Arc::new(CalcitTypeAnnotation::BufList(
          raw_args.first().map(parse_nested).unwrap_or_else(|| DYNAMIC_TYPE.clone()),
        )))
      }
      "fn" => {
        if let Some(schema_form) = raw_args.first()
          && let Some(parsed) = Self::parse_fn_annotation_from_schema_form(schema_form, generics, strict_named_refs)
        {
          return Some(parsed);
        }
        if raw_args.is_empty() {
          return Some(Arc::new(CalcitTypeAnnotation::DynFn));
        }
        emit_legacy_fn_type_syntax_warning(legacy_fn_hint, form);
        Some(Arc::new(CalcitTypeAnnotation::DynFn))
      }
      _ => None,
    }
  }

  fn parse_applied_type_form(
    head: &Calcit,
    raw_args: &[&Calcit],
    generics: &[Arc<str>],
    strict_named_refs: bool,
    from_enum_value: bool,
  ) -> Option<Arc<CalcitTypeAnnotation>> {
    let parse_nested = |item: &&Calcit| Self::parse_type_annotation_form_inner(item, generics, strict_named_refs);
    let base_name = Self::canonical_type_form_name(head);
    if base_name == Some("Ref") {
      let inner = raw_args.first().map(parse_nested).unwrap_or_else(|| DYNAMIC_TYPE.clone());
      let open_reason = Self::parse_ref_open_reason(raw_args.get(1).copied());
      if raw_args.len() > 2 || (raw_args.len() == 2 && open_reason.0.is_none()) {
        eprintln!(
          "[Warn] Ref expects 1 inner type and optional (:open <reason>), got {}",
          raw_args.len()
        );
      }
      return Some(Arc::new(CalcitTypeAnnotation::Ref(inner, open_reason)));
    }
    let base = Self::parse_type_annotation_form_inner(head, generics, strict_named_refs);
    let args = raw_args.iter().map(parse_nested).collect::<Vec<_>>();
    if args.is_empty() && matches!(base.as_ref(), CalcitTypeAnnotation::Numeric(_)) {
      return Some(base);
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
        return Some(base);
      }
      match name {
        "Dyn" => {
          return Some(Self::parse_dyn_type_expr(
            raw_args.first().copied(),
            &args,
            generics,
            strict_named_refs,
          ));
        }
        "Tuple" => {
          if args.is_empty() {
            eprintln!("[Warn] Tuple expects at least 1 element type, e.g. `Tuple Number String`");
          }
          return Some(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(args))));
        }
        "JsNullish" if args.len() == 1 => {
          return Some(Arc::new(CalcitTypeAnnotation::Nullable(args[0].clone())));
        }
        "JsPromise" if args.len() == 1 => {
          return Some(Arc::new(CalcitTypeAnnotation::JsPromise(args[0].clone())));
        }
        "Variadic" if args.len() == 1 => return Some(Arc::new(CalcitTypeAnnotation::Variadic(args[0].clone()))),
        "List" => {
          return Some(Arc::new(CalcitTypeAnnotation::List(
            args.first().cloned().unwrap_or_else(|| DYNAMIC_TYPE.clone()),
          )));
        }
        "Map" => {
          return Some(Arc::new(CalcitTypeAnnotation::Map(
            args.first().cloned().unwrap_or_else(|| DYNAMIC_TYPE.clone()),
            args.get(1).cloned().unwrap_or_else(|| DYNAMIC_TYPE.clone()),
          )));
        }
        "Set" => {
          return Some(Arc::new(CalcitTypeAnnotation::Set(
            args.first().cloned().unwrap_or_else(|| DYNAMIC_TYPE.clone()),
          )));
        }
        "Ref" => {
          let open_reason = Self::parse_ref_open_reason(raw_args.get(1).copied());
          return Some(Arc::new(CalcitTypeAnnotation::Ref(
            args.first().cloned().unwrap_or_else(|| DYNAMIC_TYPE.clone()),
            open_reason,
          )));
        }
        "BufList" => {
          return Some(Arc::new(CalcitTypeAnnotation::BufList(
            args.first().cloned().unwrap_or_else(|| DYNAMIC_TYPE.clone()),
          )));
        }
        "Fn" => {
          if let Some(parsed) = raw_args
            .first()
            .and_then(|schema_form| Self::parse_fn_annotation_from_schema_form(schema_form, generics, strict_named_refs))
          {
            return Some(parsed);
          }
        }
        _ => {}
      }
    }
    match base.as_ref() {
      CalcitTypeAnnotation::Struct(struct_def, _) => Some(Arc::new(CalcitTypeAnnotation::Struct(struct_def.clone(), Arc::new(args)))),
      CalcitTypeAnnotation::Enum(enum_def, _) => Some(Arc::new(CalcitTypeAnnotation::Enum(enum_def.clone(), Arc::new(args)))),
      CalcitTypeAnnotation::TypeRef(name, _) if strict_named_refs || name.contains('/') => {
        Some(Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), Arc::new(args))))
      }
      CalcitTypeAnnotation::AssocType(assoc_base, assoc_name, existing_args) if existing_args.is_empty() && !args.is_empty() => {
        Some(Arc::new(CalcitTypeAnnotation::AssocType(
          assoc_base.clone(),
          assoc_name.clone(),
          Arc::new(args),
        )))
      }
      // In an unscoped assertion, a quoted leaf is historically parsed as a TypeVar.
      // Type variables are not higher-kinded in Calcit, so applying arguments to one is
      // unambiguously a named type application such as `(:: 'Box :number)`.
      CalcitTypeAnnotation::TypeVar(name) if !from_enum_value && !args.is_empty() => {
        Some(Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), Arc::new(args))))
      }
      _ if from_enum_value && args.is_empty() && !matches!(base.as_ref(), CalcitTypeAnnotation::Dynamic) => Some(base),
      _ => None,
    }
  }

  pub(in crate::calcit::type_annotation) fn parse_type_annotation_form_inner(
    form: &Calcit,
    generics: &[Arc<str>],
    strict_named_refs: bool,
  ) -> Arc<CalcitTypeAnnotation> {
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
      let extra_refs = enum_value.extra.iter().collect::<Vec<_>>();
      if let Calcit::Tag(tag) = enum_value.tag.as_ref()
        && let Some(parsed) =
          Self::parse_tagged_container_or_fn_form(tag, &extra_refs, form, ":: :fn $ {} ...", true, generics, strict_named_refs)
      {
        return parsed;
      }
      if let Some(parsed) = Self::parse_applied_type_form(enum_value.tag.as_ref(), &extra_refs, generics, strict_named_refs, true) {
        return parsed;
      }
    }

    if let Calcit::List(xs) = form {
      if let Some(Calcit::Tag(tag)) = xs.first() {
        let tail = xs.iter().skip(1).collect::<Vec<_>>();
        if let Some(parsed) =
          Self::parse_tagged_container_or_fn_form(tag, &tail, form, "(:fn {} ...)", true, generics, strict_named_refs)
        {
          return parsed;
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

        let tail = xs.iter().skip(2).collect::<Vec<_>>();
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
          if let Some(parsed) =
            Self::parse_tagged_container_or_fn_form(tag, &tail, form, ":: :fn $ {} ...", false, generics, strict_named_refs)
          {
            return parsed;
          }
        }

        if let Some(base_form) = xs.get(1)
          && let Some(parsed) = Self::parse_applied_type_form(base_form, &tail, generics, strict_named_refs, false)
        {
          return parsed;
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
        Calcit::Trait(trait_def) => return Arc::new(CalcitTypeAnnotation::trait_bound(trait_def)),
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

  pub(in crate::calcit::type_annotation) fn parse_dyn_type_expr(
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
    if let Some(trait_def) = parsed_target.single_trait() {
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
