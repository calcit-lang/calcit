use super::*;

pub(super) fn source_callable_name(value: &Calcit) -> Option<&str> {
  match value {
    Calcit::Symbol { sym, .. } => Some(sym.as_ref()),
    Calcit::Import(CalcitImport { def, .. }) => Some(def.as_ref()),
    Calcit::Syntax(name, _) => Some(name.as_ref()),
    _ => None,
  }
}

pub(super) fn try_rewrite_struct_enum_constructor_head_call(
  head_form: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  _call_stack: &CallStackList,
) -> Result<Option<Calcit>, CalcitErr> {
  // Constructor sugar is only valid when the head is the data definition itself.
  // A struct instance and its struct prototype intentionally share most type
  // information, so `resolve_type_value` alone cannot distinguish them.
  let constructor_kind = match head_form {
    Calcit::StructDef(_) => Some("defstruct"),
    Calcit::EnumDef(_) => Some("defenum"),
    Calcit::Import(CalcitImport { ns, def, .. }) => data_definition_kind(ns, def),
    Calcit::Symbol { sym, info, .. } => data_definition_kind(&info.at_ns, sym),
    // A local bound to `defstruct` / `defenum` carries the definition type
    // itself; a local holding an instance carries the value type instead.
    Calcit::Local(_) => match resolve_type_value(head_form, scope_types).as_deref() {
      Some(CalcitTypeAnnotation::StructDef(_)) => Some("defstruct"),
      Some(CalcitTypeAnnotation::EnumDef(_)) => Some("defenum"),
      _ => None,
    },
    _ => None,
  };

  // Method-call syntax `(Type .method ...)` passes `Calcit::Method` as the
  // first argument and must fall through to postfix method dispatch below.
  if matches!(args.first(), Some(Calcit::Method(..))) {
    return Ok(None);
  }

  let Some(type_info) = resolve_type_value(head_form, scope_types) else {
    return Ok(None);
  };

  let resolved_struct_definition = match type_info.as_ref() {
    CalcitTypeAnnotation::StructDef(struct_def) => Some((struct_def.as_ref().clone(), None)),
    other => other.resolve_to_struct_with_ref(),
  };
  if constructor_kind == Some("defstruct")
    && let Some((struct_def, ns_def_path)) = resolved_struct_definition
  {
    if !args.len().is_multiple_of(2) {
      gen_check_warning_code(
        format!(
          "[Error] struct constructor rewrite skipped: `{}` has {} positional argument(s), expected key/value pairs, at {}/{}",
          brief_type_of_value(head_form),
          args.len(),
          file_ns,
          def_name,
        ),
        "E_STRUCT_CONSTRUCTOR_ARGS",
        file_ns,
        check_warnings,
      );
      return Ok(None);
    }

    let mut provided_fields: std::collections::HashMap<EdnTag, &Calcit> = std::collections::HashMap::new();
    let args_items = args.to_vec();
    for chunk in args_items.chunks(2) {
      if let [Calcit::Tag(key), value] = chunk {
        if !struct_def.fields.iter().any(|f| f == key) {
          gen_check_warning_code(
            format!(
              "[Error] struct constructor rewrite skipped for `{}`: key `:{}` is not a field of struct `{}` at {}/{}",
              brief_type_of_value(head_form),
              key,
              struct_def.name,
              file_ns,
              def_name,
            ),
            "E_UNKNOWN_STRUCT_FIELD",
            file_ns,
            check_warnings,
          );
          return Ok(None);
        }
        if provided_fields.insert(key.to_owned(), value).is_some() {
          gen_check_warning_code(
            format!(
              "[Error] struct constructor rewrite skipped for `{}`: duplicate field `:{}` at {}/{}",
              struct_def.name, key, file_ns, def_name,
            ),
            "E_STRUCT_DUPLICATE_FIELD",
            file_ns,
            check_warnings,
          );
          return Ok(None);
        }
      } else {
        gen_check_warning_code(
          format!(
            "[Error] struct constructor rewrite skipped for `{}`: all arguments must be tag/value pairs at {}/{}",
            brief_type_of_value(head_form),
            file_ns,
            def_name,
          ),
          "E_STRUCT_CONSTRUCTOR_ARGS",
          file_ns,
          check_warnings,
        );
        return Ok(None);
      }
    }

    for (idx, field) in struct_def.fields.iter().enumerate() {
      if !provided_fields.contains_key(field)
        && struct_def.field_default(idx).is_none()
        && !struct_def.field_types.get(idx).is_some_and(|field_type| {
          matches!(field_type.as_ref(), CalcitTypeAnnotation::Nullable(_, NullableOrigin::Inferred)) || field_type.is_option_type()
        })
      {
        gen_check_warning_code(
          format!(
            "[Error] struct constructor rewrite skipped for `{}`: required field `:{}` is missing at {}/{}",
            struct_def.name, field, file_ns, def_name,
          ),
          "E_STRUCT_MISSING_FIELD",
          file_ns,
          check_warnings,
        );
        return Ok(None);
      }
    }

    // `resolve_type_value` intentionally describes the definition value, but
    // that annotation does not always retain its source path. Keep the
    // already-resolved Import from the call head so JS codegen receives a
    // runtime reference instead of an embedded compiler-only StructDef.
    let struct_ref_node = local_definition_ref(head_form).unwrap_or_else(|| {
      let constructor_path = constructor_definition_path(head_form).or(ns_def_path);
      build_struct_ref_node(&struct_def, constructor_path, file_ns, def_name)
    });
    let mut struct_items: Vec<Calcit> = Vec::with_capacity(struct_def.fields.len() * 2 + 2);
    struct_items.push(Calcit::Proc(CalcitProc::NativeStruct));
    struct_items.push(struct_ref_node);
    // Layout order is not evaluation order. Explicit payloads must retain their
    // source order; runtimes map each tag to its nominal storage slot.
    struct_items.extend(args_items.iter().cloned());
    for (field_idx, field) in struct_def.fields.iter().enumerate() {
      if provided_fields.contains_key(field) {
        continue;
      }
      struct_items.push(Calcit::Tag(field.to_owned()));
      if let Some(default_value) = struct_def.field_default(field_idx) {
        // Declared defaults are literal constants, valid in any namespace.
        struct_items.push(calcit::struct_field_default_code(default_value));
      } else if struct_def
        .field_types
        .get(field_idx)
        .is_some_and(|field_type| field_type.is_option_type())
      {
        // Nominal Option fields use the typed `Option :none` variant when omitted.
        // The caller preprocesses the rewritten constructor, which lowers this call.
        struct_items.push(generated_core_call("Option", vec![Calcit::tag("none")], file_ns));
      } else {
        struct_items.push(Calcit::Nil);
      }
    }

    return Ok(Some(Calcit::from(struct_items)));
  }

  let resolved_enum_definition = match type_info.as_ref() {
    CalcitTypeAnnotation::EnumDef(enum_def) => Some((enum_def.as_ref().clone(), None)),
    other => other.resolve_to_enum_with_ref(),
  };
  if constructor_kind == Some("defenum")
    && let Some((enum_def, ns_def_path)) = resolved_enum_definition
  {
    let Some(first_arg) = args.first() else {
      gen_check_warning_code(
        format!(
          "[Error] enum constructor rewrite skipped: `{}` is missing variant tag at {}/{}",
          brief_type_of_value(head_form),
          file_ns,
          def_name
        ),
        "E_ENUM_CONSTRUCTOR_MISSING_TAG",
        file_ns,
        check_warnings,
      );
      return Ok(None);
    };

    let Calcit::Tag(tag) = first_arg else {
      gen_check_warning_code(
        format!(
          "[Error] enum constructor rewrite skipped for `{}`: first argument should be a variant tag, at {}/{}",
          brief_type_of_value(head_form),
          file_ns,
          def_name,
        ),
        "E_ENUM_CONSTRUCTOR_MISSING_TAG",
        file_ns,
        check_warnings,
      );
      return Ok(None);
    };

    if enum_def.find_variant(tag).is_none() {
      let variants: Vec<&str> = enum_def.variants().iter().map(|v| v.tag.ref_str()).collect();
      gen_check_warning_code(
        format!(
          "[Error] enum `{}` does not have variant `:{}`. Available: [{}], at {}/{}",
          enum_def.name(),
          tag.ref_str(),
          variants.join(", "),
          file_ns,
          def_name,
        ),
        "E_ENUM_TAG_UNKNOWN",
        file_ns,
        check_warnings,
      );
      return Ok(None);
    }

    // Direct `Op :variant` calls reach here with an Import head. Preserve its
    // namespace/definition path: lowering to an embedded enum prototype works
    // in the native evaluator but cannot be emitted as JavaScript.
    let enum_ref_node = local_definition_ref(head_form).unwrap_or_else(|| {
      let constructor_path = constructor_definition_path(head_form).or(ns_def_path);
      build_enum_ref_node(enum_def, constructor_path, file_ns, def_name)
    });
    let mut items: Vec<Calcit> = Vec::with_capacity(args.len() + 1);
    items.push(Calcit::Proc(CalcitProc::NativeNamedEnumNew));
    items.push(enum_ref_node);
    items.extend(args.to_vec());

    return Ok(Some(Calcit::from(items)));
  }

  Ok(None)
}

/// A local definition is referenced through the local itself, so every
/// backend constructs from the runtime definition value the binding holds.
pub(super) fn local_definition_ref(head_form: &Calcit) -> Option<Calcit> {
  matches!(head_form, Calcit::Local(_)).then(|| head_form.to_owned())
}

pub(super) fn constructor_definition_path(head_form: &Calcit) -> Option<(Arc<str>, Arc<str>)> {
  match head_form {
    Calcit::Import(CalcitImport { ns, def, .. }) => Some((ns.clone(), def.clone())),
    _ => None,
  }
}

pub(super) fn data_definition_kind(ns: &str, def: &str) -> Option<&'static str> {
  data_definition_kind_from_code(&program::lookup_def_code(ns, def)?)
}

pub(super) fn data_definition_kind_from_code(code: &Calcit) -> Option<&'static str> {
  // Keep accepting the minimal source markers used while definitions are still
  // bootstrapping; wrapped definitions need the complete nominal resolver.
  if let Calcit::List(items) = code {
    match items.first() {
      Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "defstruct" => return Some("defstruct"),
      Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "defenum" => return Some("defenum"),
      _ => {}
    }
  }
  match calcit::type_annotation::resolve_type_def_from_code(code)? {
    Calcit::StructDef(_) => Some("defstruct"),
    Calcit::EnumDef(_) => Some("defenum"),
    _ => None,
  }
}
