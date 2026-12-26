use super::super::*;

/// Check struct field access during preprocessing
/// Validates that field names exist in struct types when type information is available
pub(in super::super) fn check_struct_field_access(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  // `&struct:nth` embeds one concrete Struct layout in source. It is safe only
  // as compiler-generated IR: a reusable helper may later receive a different
  // nominal Struct with the same field name at another index. Keep the field
  // tag as a runtime stale-schema assertion, but reject hand-written indexed
  // access before it can escape in a published JS module.
  if let Calcit::Proc(CalcitProc::NativeStructNth) = head {
    if args.len() >= 2
      && let (Some(receiver), Some(index)) = (args.first(), args.get(1))
    {
      warn_on_raw_struct_index_access(receiver, index, args.get(2), scope_types, file_ns, call_stack, check_warnings);
    }
  }
  // Check if this is a call to &struct:get
  else if let Calcit::Proc(CalcitProc::NativeStructGet) = head {
    // &struct:get takes 2 args: (struct_value, field)
    if args.len() >= 2
      && let (Some(struct_arg), Some(field_arg)) = (args.first(), args.get(1))
    {
      check_field_in_struct(struct_arg, field_arg, scope_types, file_ns, check_warnings);
      warn_on_raw_struct_field_access(struct_arg, field_arg, scope_types, file_ns, call_stack, check_warnings);
    }
  }
  // Also check calcit.core imports that perform required struct field access.
  else if let Calcit::Import(CalcitImport { ns, def, .. }) = head {
    if ns.as_ref() == calcit::CORE_NS
      && def.as_ref() == "assoc"
      && args.len() == 3
      && let (Some(receiver), Some(field)) = (args.first(), args.get(1))
    {
      check_field_in_struct(receiver, field, scope_types, file_ns, check_warnings);
    }
    if &**ns == calcit::CORE_NS
      && (&**def == "record-get" || &**def == "&struct:get")
      && args.len() >= 2
      && let (Some(struct_arg), Some(field_arg)) = (args.first(), args.get(1))
    {
      check_field_in_struct(struct_arg, field_arg, scope_types, file_ns, check_warnings);
      warn_on_raw_struct_field_access(struct_arg, field_arg, scope_types, file_ns, call_stack, check_warnings);
    }
  }
  // Check for Method(Access) which handles .-field syntax: (.-field struct_value)
  else if let Calcit::Method(field_name, calcit::MethodKind::Access) = head {
    // .-field takes 1 arg: the struct
    if let Some(struct_arg) = args.first() {
      // Create a tag for the field name to match the check_field_in_struct signature
      let field_tag = Calcit::Tag(cirru_edn::EdnTag::from(&**field_name));
      check_field_in_struct(struct_arg, &field_tag, scope_types, file_ns, check_warnings);
    }
  }
}

pub(in super::super) fn reject_raw_primitive_in_strict_source(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
  location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  if !strict_types_enabled() || !should_emit_project_source_lint(file_ns) || file_ns == calcit::CORE_NS {
    return Ok(());
  }

  let public_struct_constructor_origin = call_stack
    .as_list()
    .iter()
    .any(|frame| matches!(frame.kind, StackKind::Macro) && frame.ns.as_ref() == calcit::CORE_NS && frame.def.as_ref() == "%{}");
  let inside_defimpl = call_stack
    .as_list()
    .iter()
    .any(|frame| matches!(frame.kind, StackKind::Macro) && frame.ns.as_ref() == calcit::CORE_NS && frame.def.as_ref() == "defimpl");

  let violation = match head {
    Calcit::Proc(CalcitProc::NativeStruct)
      if !public_struct_constructor_origin && !raw_struct_constructor_matches_known_layout(args, scope_types) =>
    {
      Some((
        "`&%{}`",
        "use the direct Struct constructor (`Struct :field value`) so field names and declared field types are validated before lowering; persisted raw constructor IR is accepted only when it names one concrete Struct and provides every declared field exactly once",
      ))
    }
    Calcit::Proc(CalcitProc::NativeStructGet) if !inside_defimpl => Some((
      "`&struct:get`",
      "use `(:field value)` or `value.:field` on a concrete Struct so the compiler validates and lowers the access",
    )),
    Calcit::Proc(CalcitProc::NativeStructNth)
      if !inside_defimpl && !raw_struct_index_matches_known_layout(args.first(), args.get(1), args.get(2), scope_types) =>
    {
      Some((
        "`&struct:nth`",
        "use named field syntax on a concrete Struct; only indexed IR with a matching nominal layout and field tag is accepted",
      ))
    }
    Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == calcit::CORE_NS && def.as_ref() == "&get-raw" && !inside_defimpl => {
      Some((
        "`&get-raw`",
        "use typed collection lookup returning Option<T>, or named Struct field syntax after narrowing the receiver",
      ))
    }
    Calcit::Import(CalcitImport { ns, def, .. })
      if ns.as_ref() == calcit::CORE_NS && def.as_ref() == "record-get" && !inside_defimpl =>
    {
      Some((
        "`record-get`",
        "use `(:field value)` or `value.:field` on a concrete Struct so the compiler validates and lowers the access",
      ))
    }
    Calcit::Symbol { sym, .. } if sym.as_ref() == "&get-raw" && !inside_defimpl => Some((
      "`&get-raw`",
      "use typed collection lookup returning Option<T>, or named Struct field syntax after narrowing the receiver",
    )),
    _ => None,
  };

  let Some((primitive, migration)) = violation else {
    return Ok(());
  };
  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!("raw primitive {primitive} is not allowed in strict project source; {migration}"),
    "E_STRUCT_CONTRACT",
    call_stack,
    location,
  ))
}

pub(in super::super) fn raw_struct_constructor_matches_known_layout(args: &CalcitList, scope_types: &ScopeTypes) -> bool {
  let Some(definition) = args.first() else {
    return false;
  };
  let resolved_struct_def = match definition {
    Calcit::StructDef(struct_def) => Some(struct_def.as_ref().to_owned()),
    Calcit::Import(CalcitImport { ns, def, .. }) if data_definition_kind(ns, def) == Some("defstruct") => {
      CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{def}")), Arc::new(vec![])).resolve_to_struct()
    }
    Calcit::Symbol { sym, info, .. }
      if !scope_types.contains_key(sym) && data_definition_kind(&info.at_ns, sym) == Some("defstruct") =>
    {
      CalcitTypeAnnotation::TypeRef(Arc::from(format!("{}/{sym}", info.at_ns)), Arc::new(vec![])).resolve_to_struct()
    }
    Calcit::Local(_) => match resolve_type_value(definition, scope_types).as_deref() {
      Some(CalcitTypeAnnotation::StructDef(struct_def)) => Some(struct_def.as_ref().to_owned()),
      _ => None,
    },
    _ => None,
  };
  let Some(struct_def) = resolved_struct_def else {
    return false;
  };
  if args.len() != 1 + struct_def.fields.len() * 2 {
    return false;
  }

  let mut provided_fields = HashSet::with_capacity(struct_def.fields.len());
  let items = args.to_vec();
  for pair in items[1..].as_chunks::<2>().0 {
    let Calcit::Tag(field) = &pair[0] else {
      return false;
    };
    if !struct_def.fields.iter().any(|declared| declared == field) || !provided_fields.insert(field.to_owned()) {
      return false;
    }
  }
  provided_fields.len() == struct_def.fields.len()
}

pub(in super::super) fn raw_struct_index_matches_known_layout(
  receiver: Option<&Calcit>,
  index: Option<&Calcit>,
  field: Option<&Calcit>,
  scope_types: &ScopeTypes,
) -> bool {
  let (Some(receiver), Some(Calcit::Number(raw_index)), Some(Calcit::Tag(field_tag))) = (receiver, index, field) else {
    return false;
  };
  resolve_type_value(receiver, scope_types)
    .as_deref()
    .and_then(CalcitTypeAnnotation::resolve_to_struct)
    .is_some_and(|struct_def| {
      *raw_index >= 0.0
        && raw_index.fract() == 0.0
        && struct_def
          .index_of(field_tag.ref_str())
          .is_some_and(|field_index| field_index == *raw_index as usize)
    })
}

pub(in super::super) fn warn_on_raw_struct_index_access(
  receiver: &Calcit,
  index: &Calcit,
  field: Option<&Calcit>,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  if !should_emit_project_source_lint(file_ns)
    || file_ns == calcit::CORE_NS
    || call_stack
      .as_list()
      .iter()
      .any(|frame| matches!(frame.kind, StackKind::Macro) && frame.def.as_ref() == "defimpl")
  {
    return;
  }

  // Typed `(:field value)` reads are lowered to `&struct:nth` and persisted in
  // Snapshot IR. Accept that representation when the receiver still proves the
  // exact nominal layout and the embedded index/tag pair agrees with it. Raw
  // indexed access is hazardous only when that proof is absent or stale.
  let matches_known_layout = raw_struct_index_matches_known_layout(Some(receiver), Some(index), field, scope_types);
  if matches_known_layout {
    return;
  }

  let (field_text, field_access_hint) = match field {
    Some(Calcit::Tag(field_tag)) => {
      let field_text = Calcit::Tag(field_tag.to_owned()).lisp_str();
      let access_hint = format!("({field_text} value)");
      (field_text, access_hint)
    }
    Some(value) => (value.lisp_str(), "(:field value)".to_owned()),
    None => ("<missing field tag>".to_owned(), "(:field value)".to_owned()),
  };
  let message = format!(
    "[Error] `&struct:nth` for {field_text} at index {} in {file_ns} has no matching concrete nominal Struct layout. A hard-coded index is unsafe in reusable or generic code. Use `{field_access_hint}` on a concrete typed Struct so the compiler derives the index; generic helpers must use a typed trait/accessor or keep a Map boundary. `&struct:nth` is valid only as compiler/runtime IR backed by matching type evidence",
    index.lisp_str()
  );
  gen_check_warning_code_at(
    message,
    "E_STRUCT_CONTRACT",
    file_ns,
    field
      .and_then(Calcit::get_location)
      .or_else(|| index.get_location())
      .or_else(|| receiver.get_location()),
    check_warnings,
  );
}

pub(in super::super) fn warn_on_raw_struct_field_access(
  receiver: &Calcit,
  field: &Calcit,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  if !should_emit_project_source_lint(file_ns)
    || file_ns == calcit::CORE_NS
    || call_stack
      .as_list()
      .iter()
      .any(|frame| matches!(frame.kind, StackKind::Macro) && frame.def.as_ref() == "defimpl")
  {
    return;
  }

  let Calcit::Tag(field_tag) = field else {
    return;
  };
  let field_text = format!(":{}", field_tag.ref_str());
  let receiver_type = resolve_type_value(receiver, scope_types);
  let (code, message) = match receiver_type.as_deref().and_then(CalcitTypeAnnotation::resolve_to_struct) {
    Some(_) => (
      "E_STRUCT_CONTRACT",
      format!(
        "[Error] direct `&struct:get` for field `{field_text}` in {file_ns} bypasses the typed source syntax. Use `({field_text} value)` or `value.{field_text}` so the checker exposes the declared field type and lowers the read to indexed `&struct:nth` access"
      ),
    ),
    None if matches!(receiver_type.as_deref(), Some(CalcitTypeAnnotation::TypeRef(..))) => {
      let type_text = receiver_type
        .as_deref()
        .map(CalcitTypeAnnotation::to_brief_string)
        .unwrap_or_else(|| ":unknown".to_owned());
      (
        "E_STRUCT_CONTRACT",
        format!(
          "[Error] direct `&struct:get` for field `{field_text}` in {file_ns} has unresolved nominal receiver `{type_text}`. Its declaration namespace or dependency could not be recovered, so the field cannot be checked or specialized. Keep/restore a qualified schema such as `'app.schema/Type`, then use `({field_text} value)` or `value.{field_text}`; do not use `&struct:get` to hide an unresolved TypeRef"
        ),
      )
    }
    None => {
      let type_text = receiver_type
        .as_deref()
        .map(CalcitTypeAnnotation::to_brief_string)
        .unwrap_or_else(|| ":unknown".to_owned());
      (
        "E_STRUCT_CONTRACT",
        format!(
          "[Error] direct `&struct:get` for field `{field_text}` in {file_ns} has receiver type `{type_text}`, so the field cannot be statically checked or specialized. Add/narrow a named Struct schema, then use `({field_text} value)` or `value.{field_text}`; reserve `&struct:get` for an intentional reusable `defimpl` or core/runtime boundary"
        ),
      )
    }
  };

  gen_check_warning_code_at(
    message,
    code,
    file_ns,
    field.get_location().or_else(|| receiver.get_location()),
    check_warnings,
  );
}

pub(in super::super) fn struct_constructor_field_literal(field: &Calcit) -> &Calcit {
  if let Calcit::List(items) = field
    && items.len() == 2
    && matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
  {
    return &items[1];
  }
  field
}

pub(in super::super) fn struct_constructor_field_name(field: &Calcit) -> Option<&str> {
  match struct_constructor_field_literal(field) {
    Calcit::Tag(name) => Some(name.ref_str()),
    Calcit::Str(name) | Calcit::Symbol { sym: name, .. } => Some(name),
    _ => None,
  }
}

/// Typed struct literal construction (#2652): a payload of type `T` for a
/// field declared `Option<T>` becomes `Option :some payload`. This covers
/// `%{}`, direct constructor calls and map literals rewritten to a struct;
/// assignments such as `assoc` keep exact payloads. Payloads that
/// are already Option-shaped, open (`Dynamic`), or bound to a struct generic
/// are left alone so a value is never wrapped twice.
pub(crate) fn lift_option_field_payload(
  value: &Calcit,
  field_type: &CalcitTypeAnnotation,
  struct_generics: &[Arc<str>],
  scope_types: &ScopeTypes,
  file_ns: &str,
) -> Option<Calcit> {
  if !field_type.is_option_type() || struct_generics.iter().any(|name| field_type.contains_type_var_named(name)) {
    return None;
  }
  let payload = field_type.option_payload()?;
  if matches!(payload.as_ref(), CalcitTypeAnnotation::Dynamic) {
    return None;
  }
  let actual = resolve_type_value(value, scope_types)?;
  if matches!(actual.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Nil) || actual.option_payload().is_some() {
    return None;
  }
  if type_inference::constructor_payload_is_proven(&actual, field_type)
    || !type_inference::constructor_payload_is_proven(&actual, &payload)
  {
    return None;
  }
  Some(Calcit::from(vec![
    Calcit::Proc(CalcitProc::NativeNamedEnumNew),
    core_import("Option", file_ns),
    Calcit::tag("some"),
    value.to_owned(),
  ]))
}

/// Applies [`lift_option_field_payload`] to every explicit field of a struct
/// literal (`[NativeStruct, prototype, :field value ...]`).
pub(in super::super) fn lift_struct_literal_options(args: &CalcitList, scope_types: &ScopeTypes, file_ns: &str) -> Option<CalcitList> {
  let prototype = args.first()?;
  let value = resolve_struct_value(prototype, scope_types)?;
  let items = args.iter().skip(1).collect::<Vec<_>>();
  if !items.len().is_multiple_of(2) || items.iter().any(|item| matches!(item, Calcit::Syntax(CalcitSyntax::ArgSpread, _))) {
    return None;
  }
  let struct_type = CalcitTypeAnnotation::struct_type(value.struct_ref.clone());
  let mut lifted = false;
  let mut next = vec![prototype.to_owned()];
  for pair in items.as_chunks::<2>().0 {
    next.push(pair[0].to_owned());
    let replacement = struct_constructor_field_name(pair[0])
      .and_then(|field| value.struct_ref.fields.iter().position(|candidate| candidate.ref_str() == field))
      .and_then(|index| type_inference::resolve_struct_field_type_by_index(&struct_type, index))
      .and_then(|field_type| lift_option_field_payload(pair[1], &field_type, &value.struct_ref.generics, scope_types, file_ns));
    lifted |= replacement.is_some();
    next.push(replacement.unwrap_or_else(|| pair[1].to_owned()));
  }
  lifted.then(|| CalcitList::from(next.as_slice()))
}

/// Check resolved constructor shapes and payloads after lowering. Both public
/// spellings reach this path; spread-bearing shapes remain runtime contracts.
pub(in super::super) fn check_struct_construction_fields(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  (file_ns, def_name): (&str, &str),
  call_location: Option<NodeLocation>,
  call_stack: &CallStackList,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) -> Result<(), CalcitErr> {
  if !matches!(head, Calcit::Proc(CalcitProc::NativeStruct)) {
    return Ok(());
  }
  let Some(prototype) = args.first() else { return Ok(()) };
  let Some(value) = resolve_struct_value(prototype, scope_types) else {
    return Ok(());
  };
  let items = args.iter().skip(1).collect::<Vec<_>>();
  if !items.iter().any(|item| matches!(item, Calcit::Syntax(CalcitSyntax::ArgSpread, _))) {
    let mut seen = HashSet::new();
    let mut problem = if !items.len().is_multiple_of(2) {
      Some("expected field/value pairs".to_owned())
    } else {
      None
    };
    for pair in items.as_chunks::<2>().0 {
      let Some(field) = struct_constructor_field_name(pair[0]) else {
        if matches!(
          struct_constructor_field_literal(pair[0]),
          Calcit::Nil | Calcit::Bool(_) | Calcit::Number(_) | Calcit::Unit
        ) {
          problem.get_or_insert_with(|| "field key must be a Tag, String or Symbol".to_owned());
        }
        continue;
      };
      if !value.struct_ref.fields.iter().any(|candidate| candidate.ref_str() == field) {
        problem.get_or_insert_with(|| format!("unknown field `:{field}`"));
      } else if !seen.insert(field) {
        problem.get_or_insert_with(|| format!("duplicate field `:{field}`"));
      }
    }
    if items.len() / 2 != value.struct_ref.fields.len() {
      problem.get_or_insert_with(|| {
        format!(
          "expected {} fields, but received {}",
          value.struct_ref.fields.len(),
          items.len() / 2
        )
      });
    }
    if let Some(problem) = problem {
      gen_check_warning_code_at(
        format!(
          "[Error] struct `{}` construction {problem} at {file_ns}/{def_name}",
          value.struct_ref.name
        ),
        "E_FN_ARG_TYPE_MISMATCH",
        file_ns,
        call_location.clone().or_else(|| prototype.get_location()),
        check_warnings,
      );
    }
  }
  let field_types = (0..value.struct_ref.fields.len())
    .filter_map(|index| {
      type_inference::resolve_struct_field_type_by_index(&CalcitTypeAnnotation::struct_type(value.struct_ref.clone()), index)
    })
    .collect::<Vec<_>>();
  let actual_types = items
    .as_chunks::<2>()
    .0
    .iter()
    .filter_map(|pair| resolve_type_value(pair[1], scope_types))
    .collect::<Vec<_>>();
  let mut field_proof = scope_types.call_type_proof(&value.struct_ref.generics, &field_types, &actual_types);
  for pair in items.as_chunks::<2>().0 {
    let Some(field) = struct_constructor_field_name(pair[0]) else {
      continue;
    };
    let Some(index) = value.struct_ref.fields.iter().position(|candidate| candidate.ref_str() == field) else {
      continue;
    };
    let Some(expected) =
      type_inference::resolve_struct_field_type_by_index(&CalcitTypeAnnotation::struct_type(value.struct_ref.clone()), index)
    else {
      continue;
    };
    if matches!(expected.as_ref(), CalcitTypeAnnotation::Dynamic) {
      continue;
    }
    if empty_container_has_no_type_evidence(pair[1], &expected) {
      continue;
    }
    let Some(actual) = resolve_type_value(pair[1], scope_types) else {
      continue;
    };
    let generic_field = value.struct_ref.generics.iter().any(|name| expected.contains_type_var_named(name));
    let proven = if generic_field {
      field_proof.prove(&actual, &expected).is_proven()
    } else {
      type_inference::constructor_payload_is_proven(&actual, &expected)
        || type_checking::expression_is_proven_for(pair[1], &expected, scope_types, false)
    };
    let expected = if generic_field {
      field_proof.result_or_open(&expected)
    } else {
      expected
    };
    if !proven {
      let location = pair[1]
        .get_location()
        .filter(|location| location.def.as_ref() != GENERATED_DEF)
        .or_else(|| call_location.clone())
        .or_else(|| prototype.get_location());
      let field_path = format!("struct.{}.fields.{field}", value.struct_ref.name);
      // The relation has already failed. Identify a missing entry binding
      // without treating symbolic slot identity as concrete type evidence.
      if matches!(
        actual.prove_with_bindings(&expected, &mut HashMap::new()),
        TypeProof::NeedsBoundary(TypeBoundaryReason::UnresolvedTypeSlot)
      ) && let Some((path, slot)) =
        find_unbound_type_slot_schema(&expected, &field_path).or_else(|| find_unbound_type_slot_schema(&actual, &field_path))
      {
        let owner = location.as_ref().map(|location| location.def.as_ref()).unwrap_or(def_name);
        return Err(unbound_type_slot_error(file_ns, owner, &path, &slot, call_stack, location.clone()));
      }
      let mut message = format!(
        "[Error] struct `{}` field `:{field}` expects type `{}`, but got `{}` at {file_ns}/{def_name}",
        value.struct_ref.name,
        expected.to_brief_string(),
        actual.to_brief_string(),
      );
      let effect_mismatch = type_checking::callback_effect_mismatch_for_target(
        expected.as_ref(),
        actual.as_ref(),
        &format!("struct `{}` field `:{field}`", value.struct_ref.name),
        false,
      );
      if let Some(mismatch) = &effect_mismatch {
        type_checking::append_callback_effect_mismatch_message(&mut message, mismatch);
      }
      gen_check_warning_code_at_with_types_and_hint(
        message,
        "E_FN_ARG_TYPE_MISMATCH",
        file_ns,
        location,
        expected.to_brief_string(),
        actual.to_brief_string(),
        effect_mismatch.map(|mismatch| mismatch.hint),
        check_warnings,
      );
    }
  }
  Ok(())
}

pub(in super::super) fn struct_update_pairs<'a>(head: &Calcit, args: &'a CalcitList) -> Option<Vec<(usize, &'a Calcit, &'a Calcit)>> {
  Some(match head {
    Calcit::Proc(CalcitProc::NativeStructAssoc) if args.len() == 3 => match (args.get(1), args.get(2)) {
      (Some(field), Some(value)) => vec![(2, field, value)],
      _ => return None,
    },
    Calcit::Proc(CalcitProc::NativeStructAssocAt) if args.len() == 4 => match (args.get(2), args.get(3)) {
      (Some(field), Some(value)) => vec![(3, field, value)],
      _ => return None,
    },
    Calcit::Proc(CalcitProc::NativeStructWith) if args.len() >= 3 && (args.len() - 1).is_multiple_of(2) => {
      let items = args.iter().skip(1).collect::<Vec<_>>();
      items
        .as_chunks::<2>()
        .0
        .iter()
        .enumerate()
        .map(|(index, pair)| (2 + index * 2, pair[0], pair[1]))
        .collect()
    }
    Calcit::Proc(CalcitProc::NativeStructWithAt) if args.len() >= 4 && (args.len() - 1).is_multiple_of(3) => {
      let items = args.iter().skip(1).collect::<Vec<_>>();
      items
        .as_chunks::<3>()
        .0
        .iter()
        .enumerate()
        .map(|(index, triple)| (3 + index * 3, triple[1], triple[2]))
        .collect()
    }
    _ => return None,
  })
}

/// Apply the shared directional proof to a concrete nominal field write.
/// A polymorphic call such as nominal `assoc` is lowered to a Struct update
/// procedure after the direct-call checks ran; prove its field value against
/// the declared field type as if the procedure had been written directly. The
/// runtime field check stays as the final safeguard. Prove the original argument
/// layout before inserting a field index, so diagnostics keep source positions.
pub(in super::super) fn check_and_lower_specialized_struct_update(
  specialized: Calcit,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let Calcit::List(items) = &specialized else {
    return Ok(specialized);
  };
  let Some(head) = items.first() else { return Ok(specialized) };
  if !matches!(head, Calcit::Proc(CalcitProc::NativeStructAssoc | CalcitProc::NativeStructAssocAt)) {
    return Ok(specialized);
  }
  let args = items.drop_left();
  reject_unproven_struct_update(head, &args, scope_types, file_ns, call_stack)?;
  Ok(lower_static_struct_assoc(head, &args, scope_types).map_or(specialized, Calcit::from))
}

pub(in super::super) fn reject_unproven_struct_update(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if !REQUIRE_ASSERTION_PROOF.with(Cell::get) {
    return Ok(());
  }
  let Some(pairs) = struct_update_pairs(head, args) else {
    return Ok(());
  };
  let Some(receiver) = args.first() else { return Ok(()) };
  // Unresolved name-based writes validate the actual field contract at runtime
  // and fail closed when it cannot be proved. Indexed source calls still need
  // static evidence; only lowering may carry an already proved field update.
  let runtime_checked = matches!(head, Calcit::Proc(CalcitProc::NativeStructAssoc | CalcitProc::NativeStructWith));
  for (index, field, _) in pairs {
    if runtime_checked
      && (!matches!(field, Calcit::Tag(_) | Calcit::Str(_))
        || !resolve_type_value(receiver, scope_types).is_some_and(|ty| ty.resolve_to_struct().is_some()))
    {
      continue;
    }
    let field_name = match field {
      Calcit::Tag(tag) => tag.ref_str(),
      Calcit::Str(name) => name.as_ref(),
      _ => {
        return Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Type,
          "nominal write requires a statically resolved field before its value contract can be proved",
          "E_CALL_ARGUMENT_UNPROVEN",
          call_stack,
          field.get_location().or_else(|| receiver.get_location()),
        ));
      }
    };
    let Some(expected) = infer_struct_field_type(receiver, field_name, scope_types) else {
      return Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        format!("nominal write cannot resolve field :{field_name} on the receiver"),
        if resolve_type_value(receiver, scope_types).is_some_and(|ty| ty.resolve_to_struct().is_some()) {
          "E_FN_ARG_TYPE_MISMATCH"
        } else {
          "E_CALL_ARGUMENT_UNPROVEN"
        },
        call_stack,
        field.get_location().or_else(|| receiver.get_location()),
      ));
    };
    let mut expected_types = vec![calcit::DYNAMIC_TYPE.clone(); args.len()];
    expected_types[index] = expected;
    let CalcitTypeAnnotation::Fn(signature) = CalcitTypeAnnotation::from_function_parts(expected_types, calcit::DYNAMIC_TYPE.clone())
    else {
      unreachable!("function parts produce a function signature")
    };
    let value_location = args
      .get(index)
      .and_then(|value| value.get_location())
      .or_else(|| field.get_location())
      .or_else(|| receiver.get_location());
    reject_strict_unproven_generic_relation(head, args, &signature, scope_types, file_ns, call_stack, value_location).map_err(
      |mut error| {
        if error.hint.is_none() {
          error.hint = Some(format!("Nominal field :{field_name}; prove the assigned value before updating this field. A wrapper or return declaration is not a checked conversion.").into_boxed_str());
        }
        error
      },
    )?;
  }
  Ok(())
}

/// Validate statically known struct updates before they are rewritten to the indexed runtime procs.
/// This is the checking counterpart to preserving the receiver's nominal return type in inference.
pub(in super::super) fn check_struct_update_fields(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  let Some(pairs) = struct_update_pairs(head, args) else { return };

  let Some(struct_arg) = args.first() else { return };
  for (_, field_arg, value_arg) in pairs {
    check_field_in_struct(struct_arg, field_arg, scope_types, file_ns, check_warnings);

    let field_name = match field_arg {
      Calcit::Tag(tag) => tag.ref_str(),
      Calcit::Str(name) => name.as_ref(),
      Calcit::Symbol { sym, .. } => sym.as_ref(),
      _ => continue,
    };
    let Some(expected_type) = infer_struct_field_type(struct_arg, field_name, scope_types) else {
      continue;
    };
    if matches!(expected_type.as_ref(), CalcitTypeAnnotation::Dynamic) {
      continue;
    }
    if let Some(actual_type) = resolve_type_value(value_arg, scope_types)
      && !actual_type.as_ref().is_compatible_with(expected_type.as_ref())
      && !type_checking::expression_is_proven_for(value_arg, &expected_type, scope_types, false)
    {
      gen_check_warning_code_at(
        format!(
          "[Error] struct update field `:{field_name}` expects type `{}`, but got `{}` at {file_ns}/{def_name}",
          expected_type.to_brief_string(),
          actual_type.to_brief_string(),
        ),
        "E_STRUCT_CONTRACT",
        file_ns,
        value_arg
          .get_location()
          .or_else(|| field_arg.get_location())
          .or_else(|| struct_arg.get_location()),
        check_warnings,
      );
    }
  }
}

/// Helper to validate a field exists in a struct type
pub(in super::super) fn check_field_in_struct(
  struct_arg: &Calcit,
  field_arg: &Calcit,
  scope_types: &ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  check_field_in_struct_at(struct_arg, field_arg, scope_types, file_ns, None, check_warnings);
}

/// Like `check_field_in_struct`, but a `source_location` marks the read as the
/// user's own even when both operands were generated (the field reads that
/// `let{}` expands to), and the diagnostic points at that location.
pub(in super::super) fn check_field_in_struct_at(
  struct_arg: &Calcit,
  field_arg: &Calcit,
  scope_types: &ScopeTypes,
  file_ns: &str,
  source_location: Option<NodeLocation>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  // Macro-generated struct dispatch (for example struct pattern matching)
  // may deliberately probe variant-specific fields after its own nominal
  // guard. Source-level field diagnostics are emitted before expansion, so do
  // not report those internal probes as user mistakes.
  if source_location.is_none()
    && [struct_arg.get_location(), field_arg.get_location()]
      .into_iter()
      .flatten()
      .any(|location| location.def.as_ref() == GENERATED_DEF)
  {
    return;
  }

  // Get the type of the struct argument - reuse resolve_type_value
  let Some(type_info) = resolve_type_value(struct_arg, scope_types) else {
    return; // No type info available
  };

  // Only validate struct types
  let Some(struct_def) = type_info.as_ref().resolve_to_struct() else {
    return; // Not a struct type
  };

  // Extract field name from the argument
  let field_name = match field_arg {
    Calcit::Tag(tag) => tag.ref_str(),
    Calcit::Str(s) => s.as_ref(),
    Calcit::Symbol { sym, .. } => sym.as_ref(),
    _ => return, // Can't check dynamic field names
  };

  // Check if field exists in struct
  if struct_def.index_of(field_name).is_some() {
    return; // Field found, validation passed
  }

  // Field not found, generate warning
  let available_fields: Vec<&str> = struct_def.fields.iter().map(|f| f.ref_str()).collect();
  gen_check_warning_code_at(
    format!(
      "[Error] Field `:{field_name}` does not exist in struct `{}`. Available fields: [{}]. Struct field access is required and never returns nil/Option for a missing field; use a declared field instead",
      struct_def.name,
      available_fields
        .iter()
        .map(|field| format!(":{field}"))
        .collect::<Vec<_>>()
        .join(", ")
    ),
    "E_STRUCT_CONTRACT",
    file_ns,
    source_location
      .or_else(|| field_arg.get_location())
      .or_else(|| struct_arg.get_location()),
    check_warnings,
  );
}

/// Check enum construction (%::) for variant existence and payload arity
pub(crate) fn check_enum_construction(
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  // %:: takes: (enum-proto, tag, ...payloads)
  // args here excludes the proc itself, so: (enum-proto, tag, ...payloads)
  if args.len() < 2 {
    return; // Not enough args to check
  }

  let Some(enum_arg) = args.first() else { return };

  let Some(tag_arg) = args.get(1) else { return };

  // Resolve enum prototype
  let Some(enum_proto) = resolve_enum_value(enum_arg, scope_types) else {
    return; // Can't resolve enum, skip check
  };

  // Extract tag name
  let tag_name = match tag_arg {
    Calcit::Tag(tag) => tag.ref_str(),
    Calcit::Symbol { sym, .. } => sym.as_ref(),
    _ => return, // Dynamic tag, can't check statically
  };

  // Check if variant exists
  let Some(variant) = enum_proto.find_variant_by_name(tag_name) else {
    let available_variants: Vec<&str> = enum_proto.variants().iter().map(|v| v.tag.ref_str()).collect();
    gen_check_warning_code(
      format!(
        "[Error] Enum `{}` does not have variant `:{tag_name}`. Available variants: [{}], at {file_ns}/{def_name}",
        enum_proto.name(),
        available_variants.join(", ")
      ),
      "E_ENUM_CONTRACT",
      file_ns,
      check_warnings,
    );
    return;
  };

  // Check payload arity
  let expected_arity = variant.arity();
  let actual_arity = args.len().saturating_sub(2); // Subtract enum-proto and tag

  if expected_arity != actual_arity {
    gen_check_warning_code(
      format!(
        "[Error] Enum `{}::{}` expects {} payload(s), but got {}, at {file_ns}/{def_name}",
        enum_proto.name(),
        tag_name,
        expected_arity,
        actual_arity
      ),
      "E_ENUM_CONTRACT",
      file_ns,
      check_warnings,
    );
    return;
  }

  // Check payload types
  for (idx, (payload_arg, expected_type)) in args.iter().skip(2).zip(variant.payload_types().iter()).enumerate() {
    let expected_type = resolve_enum_payload_type(&enum_proto, expected_type.clone());
    if matches!(expected_type.as_ref(), CalcitTypeAnnotation::Dynamic) {
      continue; // No type constraint for this payload
    }

    if let Some(actual_type) = resolve_type_value(payload_arg, scope_types)
      && !actual_type.as_ref().is_compatible_with(expected_type.as_ref())
      && !type_checking::expression_is_proven_for(payload_arg, &expected_type, scope_types, false)
    {
      let expected_str = expected_type.as_ref().to_brief_string();
      let actual_str = actual_type.as_ref().to_brief_string();
      gen_check_warning_code(
        format!(
          "[Error] Enum `{}::{}` payload {} expects type `{expected_str}`, but got `{actual_str}`, at {file_ns}/{def_name}",
          enum_proto.name(),
          tag_name,
          idx + 1
        ),
        "E_ENUM_CONTRACT",
        file_ns,
        check_warnings,
      );
    }
  }
}
