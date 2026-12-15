use super::*;

pub(super) fn canonical_absence_operation_name(head: &Calcit) -> Option<&str> {
  match head {
    Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == calcit::CORE_NS => Some(def.as_ref()),
    // Polymorphic membership calls are specialized before the final warning
    // pass. Keep their source-level meaning so the same typed-membership
    // exemption applies to both `(includes? set value)` and its native form.
    Calcit::Proc(CalcitProc::NativeListContains | CalcitProc::NativeMapContains) => Some("contains?"),
    Calcit::Proc(CalcitProc::NativeListIncludes | CalcitProc::NativeMapIncludes | CalcitProc::NativeSetIncludes) => Some("includes?"),
    Calcit::Proc(proc) => Some(proc.as_ref()),
    Calcit::Method(name, _) => Some(name.as_ref()),
    _ => None,
  }
}

pub(super) fn nominal_enum_type_name(annotation: &CalcitTypeAnnotation) -> Option<String> {
  // Local hints may retain an unqualified TypeRef, while field access carries
  // the qualified reference. Resolve their nominal identity, not their name.
  let CalcitTypeAnnotation::TypeRef(name, _) = annotation else {
    return None;
  };
  match name.as_ref() {
    "calcit.core/Option" => Some("Option".to_owned()),
    "calcit.core/Result" => Some("Result".to_owned()),
    "Option" | "Result" => {
      let (_, Some((ns, name))) = annotation.resolve_to_enum_with_ref()? else {
        return None;
      };
      if ns.as_ref() != calcit::CORE_NS {
        return None;
      }
      match name.as_ref() {
        "Option" | "Result" => Some(name.to_string()),
        _ => None,
      }
    }
    _ => None,
  }
}

/// Name of the core enum built by a lowered `Option :some x` / `Result :ok x` constructor call.
pub(super) fn lowered_core_enum_constructor_name(value: &Calcit) -> Option<&str> {
  let Calcit::List(items) = value else {
    return None;
  };
  match (items.first(), items.get(1)) {
    (Some(Calcit::Proc(CalcitProc::NativeNamedEnumNew)), Some(Calcit::Import(CalcitImport { ns, def, .. })))
      if ns.as_ref() == calcit::CORE_NS && matches!(def.as_ref(), "Option" | "Result") =>
    {
      Some(def.as_ref())
    }
    _ => None,
  }
}

/// `unsafe-coerce x 'Dynamic` deliberately erases a value. Assertion proof
/// ignores the coercion contract, but the erasure is still not a nullable use.
pub(super) fn is_explicit_dynamic_erasure(value: &Calcit) -> bool {
  let Calcit::List(items) = value else {
    return false;
  };
  if !matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::UnsafeCoerce, _))) {
    return false;
  }
  matches!(
    items.get(2),
    Some(Calcit::List(target))
      if matches!(target.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
        && matches!(target.get(1), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "Dynamic")
  )
}

pub(super) fn nominal_enum_expression_name(value: &Calcit, scope_types: &ScopeTypes) -> Option<String> {
  if let Some(value_type) = resolve_type_value(value, scope_types)
    && let Some(enum_name) = nominal_enum_type_name(value_type.as_ref())
  {
    return Some(enum_name);
  }

  let Calcit::List(items) = value else {
    return None;
  };
  let declared_enum_name = match items.first() {
    Some(Calcit::Import(CalcitImport { ns, def, .. })) => match program::lookup_def_schema(ns, def).as_ref() {
      CalcitTypeAnnotation::Fn(info) => nominal_enum_type_name(info.return_type.as_ref()),
      _ => None,
    },
    Some(Calcit::Fn { info, .. }) => nominal_enum_type_name(info.return_type.as_ref()),
    _ => None,
  };
  if let Some(enum_name) = declared_enum_name {
    return Some(enum_name);
  }
  if let Some(enum_name) = lowered_core_enum_constructor_name(value) {
    return Some(enum_name.to_owned());
  }
  match items.first().and_then(canonical_absence_operation_name) {
    Some("find" | "find-index" | "index-of" | "first" | "last" | "nth" | "get" | "get-env" | "impl-origin" | "enum-definition") => {
      Some("Option".to_owned())
    }
    Some("parse-float" | "get-in") => Some("Result".to_owned()),
    _ => None,
  }
}

pub(super) fn core_stringification_operation(head: &Calcit) -> Option<&str> {
  match head {
    Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == calcit::CORE_NS && def.as_ref() == "str" => Some(def.as_ref()),
    Calcit::Fn { info, .. } if info.def_ns.as_ref() == calcit::CORE_NS && info.name.as_ref() == "str" => Some(info.name.as_ref()),
    Calcit::Proc(CalcitProc::TurnString) => Some("&turn-string"),
    _ => None,
  }
}

pub(super) fn reject_strict_nominal_enum_stringification(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if !strict_types_enabled() || !should_emit_project_source_lint(file_ns) {
    return Ok(());
  }
  let Some(operation) = core_stringification_operation(head) else {
    return Ok(());
  };
  let Some((value, enum_name)) = args.iter().find_map(|value| {
    let enum_name = nominal_enum_expression_name(value, scope_types)?;
    Some((value, enum_name))
  }) else {
    return Ok(());
  };

  let handling = if enum_name == "Option" {
    "pattern-match the Option or use an explicit Option helper such as `.unwrap-or` before converting its payload"
  } else {
    "pattern-match the Result and convert the success or error payload deliberately"
  };
  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!(
      "implicit `{operation}` stringification of `{enum_name}` is not allowed in strict code at {file_ns}/{def_name}; {handling}; use `to-lispy-string` only when the enum representation itself is intended"
    ),
    "E_NOMINAL_ENUM_STRINGIFICATION",
    call_stack,
    value.get_location().or_else(|| head.get_location()),
  ))
}

/// Return the nominal element type used by a membership operation, when the
/// collection has enough static information to prove it. `includes?` checks
/// map values while `contains?` checks map keys.
pub(super) fn nominal_enum_membership_element_name(operation: &str, collection: &Calcit, scope_types: &ScopeTypes) -> Option<String> {
  if let Some(collection_type) = resolve_type_value(collection, scope_types) {
    let element_type = match (operation, collection_type.as_ref()) {
      ("includes?", CalcitTypeAnnotation::List(item) | CalcitTypeAnnotation::Set(item)) => item,
      ("includes?", CalcitTypeAnnotation::Map(_, value)) => value,
      ("contains?", CalcitTypeAnnotation::Set(item)) => item,
      ("contains?", CalcitTypeAnnotation::Map(key, _)) => key,
      _ => return None,
    };
    if let Some(enum_name) = nominal_enum_type_name(element_type.as_ref()) {
      return Some(enum_name);
    }
  }

  // The first warning pass runs while a literal's generic constructor can
  // still lack a synthesized return type. Its members have already been
  // preprocessed, though, so a homogeneous literal still proves membership
  // safe without relying on Dynamic inference.
  let Calcit::List(items) = collection else {
    return None;
  };
  let supports_element_membership = matches!(
    (operation, items.first()),
    ("includes?", Some(Calcit::Proc(CalcitProc::List | CalcitProc::Set))) | ("contains?", Some(Calcit::Proc(CalcitProc::Set)))
  );
  if !supports_element_membership {
    return None;
  }
  let mut elements = items.iter().skip(1);
  let element_name = nominal_enum_expression_name(elements.next()?, scope_types)?;
  elements
    .all(|item| nominal_enum_expression_name(item, scope_types).as_deref() == Some(element_name.as_str()))
    .then_some(element_name)
}

#[cfg(test)]
pub(super) fn warn_on_nominal_enum_legacy_absence_use(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  warn_on_nominal_enum_legacy_absence_use_at(head, args, scope_types, file_ns, def_name, None, check_warnings);
}

/// `call_location` is the source call, used when neither the processed head
/// nor the value carries a coordinate (a lowered `(get m k)` or `None`).
pub(super) fn warn_on_nominal_enum_legacy_absence_use_at(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  call_location: Option<NodeLocation>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  if file_ns == calcit::CORE_NS {
    return;
  }

  let Some(operation) = canonical_absence_operation_name(head) else {
    return;
  };
  if !matches!(
    operation,
    "nil?"
      | "non-nil?"
      | "list?"
      | "map?"
      | "set?"
      | "tag?"
      | "number?"
      | "string?"
      | "keyword?"
      | "symbol?"
      | "fn?"
      | "bool?"
      | "buffer?"
      | "cirru-quote?"
      | "ref?"
      | "macro?"
      | "syntax?"
      | "enum?"
      | "struct?"
      | "get"
      | "nth"
      | "first"
      | "last"
      | "count"
      | "empty?"
      | "contains?"
      | "includes?"
      | "assoc"
      | "assoc-in"
      | "dissoc"
      | "dissoc-in"
      | "merge"
      | "update"
      | "update-in"
      | "="
      | "&="
      | "&compare"
  ) {
    return;
  }

  // Membership is safe when both the collection element and candidate carry
  // the same nominal enum. In particular, Set<Option<T>> membership compares
  // Option values; it does not recover a nullable payload.
  if matches!(operation, "contains?" | "includes?")
    && args.len() == 2
    && let (Some(collection), Some(candidate)) = (args.first(), args.get(1))
    && let Some(candidate_enum) = nominal_enum_expression_name(candidate, scope_types)
    && nominal_enum_membership_element_name(operation, collection, scope_types).as_deref() == Some(candidate_enum.as_str())
  {
    return;
  }

  // Collection writes consume the receiver structurally, but store keys,
  // values and callback arguments intact. Their ordinary contracts check
  // those arguments; storing an Option/Result is not nullable receiver use.
  let structural_arg_count = if matches!(operation, "assoc" | "assoc-in" | "update" | "update-in") {
    1
  } else {
    args.len()
  };
  let nominal_args = args
    .iter()
    .take(structural_arg_count)
    .filter_map(|value| {
      // A literal `Option :some x` is a deliberate construction, not a migrated nullable API result.
      // A nil test on a literal Option is still always wrong (#2653).
      let nil_test_on_option = matches!(operation, "nil?" | "non-nil?");
      if lowered_core_enum_constructor_name(value).is_some_and(|name| !(nil_test_on_option && name == "Option"))
        || is_explicit_dynamic_erasure(value)
      {
        return None;
      }
      let enum_name = nominal_enum_expression_name(value, scope_types)?;
      Some((value, enum_name))
    })
    .collect::<Vec<_>>();
  let Some((value, enum_name)) = nominal_args.first() else {
    return;
  };

  // Equality between values of the same nominal enum is intentional and safe.
  // A nominal value compared with a payload or a Dynamic value, however, is a
  // common migration bug after a nullable API starts returning Option/Result.
  if matches!(operation, "=" | "&=")
    && args.iter().all(|arg| {
      nominal_enum_expression_name(arg, scope_types)
        .or_else(|| lowered_core_enum_constructor_name(arg).map(str::to_owned))
        .is_some_and(|current| &current == enum_name)
    })
  {
    return;
  }

  let guidance = match operation {
    "nil?" | "non-nil?" if enum_name == "Option" => "use `.none?` / `.some?` instead of nullable-value predicates".to_owned(),
    "nil?" | "non-nil?" => "use native `match` to inspect the nominal enum variant".to_owned(),
    "=" | "&=" if enum_name == "Option" => {
      "compare Option values only with other Options, or unwrap/pattern-match before comparing a payload".to_owned()
    }
    "=" | "&=" => "compare values of the same nominal enum, or pattern-match before comparing a payload".to_owned(),
    "&compare" if enum_name == "Option" => "unwrap or pattern-match the Option before comparing its payload".to_owned(),
    "list?" | "map?" | "set?" | "struct?" | "enum?" | "struct-def?" | "enum-def?" | "tag?" | "number?" | "string?" | "keyword?"
    | "symbol?" | "fn?" | "bool?" | "buffer?" | "cirru-quote?" | "ref?" | "macro?" | "syntax?" => {
      "pattern-match the nominal enum before applying a payload type predicate".to_owned()
    }
    _ if enum_name == "Option" => {
      "use `if-let`/`match` for branches or an Option method such as `.unwrap-or` to access the payload".to_owned()
    }
    _ => "use native `match` instead of positional access on the nominal enum".to_owned(),
  };
  // Prefer a source coordinate over a gensym local's `gen%` one, so a nil
  // check expanded from `either` points at the written call.
  let candidates = [head.get_location(), option_check_location(value), call_location];
  let location = candidates
    .iter()
    .flatten()
    .find(|location| location.def.as_ref() != GENERATED_DEF)
    .or_else(|| candidates.iter().flatten().next())
    .cloned();
  // The `:nil` arm of a lowered `match (data-view opt)` tests the local the
  // lowering bound itself; it is not a nil check the user (or a macro) wrote.
  if matches!(operation, "nil?" | "non-nil?")
    && let Calcit::Symbol { sym, .. } | Calcit::Local(CalcitLocal { sym, .. }) = value
    && DATA_VIEW_GUARD_LOCALS.with(|locals| locals.borrow().contains(sym))
  {
    return;
  }
  // `nil?` / `non-nil?` (and `either`, which expands to `nil?`) never see
  // `None` as nil, so on an Option they are always wrong (#2653).
  if enum_name == "Option"
    && matches!(operation, "nil?" | "non-nil?")
    && should_emit_project_source_lint(file_ns)
    && let Some(location) = location.clone()
  {
    let def_name = if def_name == "??" || def_name == GENERATED_DEF {
      location.def.as_ref()
    } else {
      def_name
    };
    report_option_nil_check(
      format!(
        "`{operation}` on Option value `{value}` in {file_ns}/{def_name} is always {}",
        operation == "non-nil?"
      ),
      location,
    );
    return;
  }
  let message = format!(
    "[Error] `{operation}` consumes nominal enum `{enum_name}` value `{value}` in {file_ns}/{def_name}; this often indicates a nullable-returning API migrated to a nominal type; {guidance}"
  );
  if let Some(location) = location {
    gen_check_warning_with_location_code(message, "E_NOMINAL_ENUM_LEGACY_USE", location, check_warnings);
  } else {
    gen_check_warning_code(message, "E_NOMINAL_ENUM_LEGACY_USE", file_ns, check_warnings);
  }
}

/// `.unwrap-or X nil` turns an Option back into the nil it replaced: callers see
/// absence as a value again and every later `nil?`/`either` works as before.
/// Payloads with a concrete type are already rejected by the argument check;
/// this covers the open (Dynamic) payload that accepts nil as a default. Exempt
/// only an actual host sink or a tail expression returned as `JsNullish`.
pub(super) fn warn_on_option_erased_to_nil(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
) {
  if args.len() != 2 || !matches!(args.get(1), Some(Calcit::Nil)) {
    return;
  }
  if file_ns.starts_with(calcit::CORE_NS) || !should_emit_project_source_lint(file_ns) || option_to_nil_is_host_boundary() {
    return;
  }
  let Some(receiver) = args.first() else {
    return;
  };
  let proven_option = match head {
    Calcit::Method(name, _) if name.as_ref() == "unwrap-or" => {
      nominal_enum_expression_name(receiver, scope_types).as_deref() == Some("Option")
    }
    Calcit::Import(CalcitImport { ns, def, .. }) => ns.as_ref() == calcit::CORE_NS && def.as_ref() == "option:unwrap-or",
    _ => false,
  };
  if !proven_option {
    return;
  }
  let shape = "`.unwrap-or … nil`";
  if let Some(location) = head
    .get_location()
    .filter(|location| location.ns.as_ref() == file_ns && location.def.as_ref() != GENERATED_DEF)
  {
    report_option_erased_to_nil(shape, file_ns, location);
    return;
  }
  // No coordinate in this namespace: the call may be written in a macro body.
  if let Some(origin) = macro_erasure_origin(call_stack, is_unwrap_or_nil_form, head.get_location()) {
    report_macro_option_erased_to_nil(shape, origin, call_stack);
    return;
  }
  if let Some(location) = source_location_in_namespace(receiver, file_ns) {
    report_option_erased_to_nil(shape, file_ns, location);
  }
}

/// Blocking since 0.41.0 (#2653): nil-based tests on an Option value. `None`
/// is a value, not nil, so `nil?`, `non-nil?`, `either` and truthiness
/// (`if`, `when`, `or`, `and`) never see it as absent. Only project
/// namespaces are checked, like `E_OPTION_ERASED_TO_NIL`.
/// Method spelling of each core `option:*` helper. The helpers stay as the
/// implementations behind those methods; application code calls the method.
pub(super) fn option_helper_method(def: &str) -> Option<&'static str> {
  Some(match def {
    "option:some?" => ".some?",
    "option:none?" => ".none?",
    "option:unwrap" => ".unwrap",
    "option:unwrap-or" => ".unwrap-or",
    "option:map" => ".map",
    "option:and-then" => ".and-then",
    "option:or-else" => ".or-else",
    "option:fold" => ".fold",
    _ => return None,
  })
}

/// `%{} Point (:x 1) (:y 2)` and dynamic `%{} proto (:x 1)` written in project
/// code are banned in favor of nominal `defstruct` direct constructors
/// (`Point :x 1 :y 2`). Calls generated by core macros carry a core (or no)
/// coordinate and are not reported; Snapshot storage records (`%{} 'CodeEntry`)
/// are parsed as EDN rather than preprocessed as user expressions.
pub(super) fn note_percent_struct_literal(
  info: &CalcitMacro,
  head: &Calcit,
  args: &CalcitList,
  scope_defs: &HashSet<Arc<str>>,
  file_ns: &str,
) {
  if IN_LET_LAMBDA_RECHECK.with(Cell::get)
    || in_case_body_verification()
    || info.def_ns.as_ref() != calcit::CORE_NS
    || info.name.as_ref() != "%{}"
    || is_core_or_replay_ns(file_ns)
    || !should_emit_project_source_lint(file_ns)
  {
    return;
  }
  let Some(location) = head.get_location() else {
    return;
  };
  if location.ns.as_ref() != file_ns || location.def.as_ref() == GENERATED_DEF {
    return;
  }
  if matches!(args.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "_") {
    return;
  }
  let named_defstruct = match args.first() {
    Some(Calcit::Symbol { sym, info: sym_info, .. }) if !scope_defs.contains(sym) => {
      let resolved = match sym.split_once('/') {
        Some((alias, def)) if !alias.is_empty() && !def.is_empty() => {
          program::lookup_ns_target_in_import(&sym_info.at_ns, alias).map(|target_ns| (target_ns, Arc::<str>::from(def)))
        }
        // `:refer` may rename nothing today, but keep the target definition name.
        _ => Some(match program::lookup_refer_target_in_import(&sym_info.at_ns, sym) {
          Some((target_ns, target_def)) => (target_ns, target_def),
          None => (sym_info.at_ns.to_owned(), sym.to_owned()),
        }),
      };
      resolved.and_then(|(target_ns, def)| {
        let is_defstruct = matches!(
          program::lookup_def_code(&target_ns, def.as_ref()),
          Some(Calcit::List(code)) if matches!(code.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "defstruct")
        );
        is_defstruct.then_some(sym.as_ref())
      })
    }
    _ => None,
  };
  let message = if let Some(sym) = named_defstruct {
    let fields = args
      .iter()
      .skip(1)
      .filter_map(|entry| match entry {
        Calcit::List(pair) => pair.first().map(|field| format!("{field}")),
        _ => None,
      })
      .collect::<Vec<_>>();
    let suggestion = if fields.is_empty() {
      format!("({sym})")
    } else {
      format!("{sym} {} …", fields.join(" … "))
    };
    format!(
      "[Error] `%{{}} {sym}` builds a Struct whose definition is known; use the direct constructor `{suggestion}`, which also fills defaults and `Option :none`. Run `calcit fix --rule named-struct-constructor-v1` to rewrite it when the Struct is defined in the project"
    )
  } else {
    "[Error] dynamic `%{}` constructs a struct from a non-nominal prototype and is banned in user code; define a nominal `defstruct` and use direct constructor syntax (e.g. `Struct :field value`)"
      .to_owned()
  };
  push_advisory(LocatedWarning::new_with_detail(
    message,
    location,
    Some(crate::snapshot::LEGACY_DYNAMIC_STYLE_ERROR.to_owned()),
    None,
  ));
}

pub(super) fn legacy_migration_advisory_for_core_name(
  name: &str,
  allow_runtime_predicate_warning: bool,
) -> Option<(&'static str, String)> {
  match name {
    "nil->option" => {
      if current_function_allows_nil_bridge() {
        None
      } else {
        Some((
          crate::snapshot::LEGACY_NIL_USAGE_ERROR,
          "[Error] `nil->option` is forbidden in ordinary user code (0.64.0); construct `Option` with `Some` / `None` directly, use `js-nullish->option` inside `:features :js-ffi` boundaries, or declare `(:open :host)` / `(:open :decode)` on an intentional open boundary"
            .to_owned(),
        ))
      }
    }
    "nil?" | "non-nil?" => {
      if allow_runtime_predicate_warning {
        Some((
          crate::snapshot::RUNTIME_TYPE_PREDICATE_WARNING,
          format!(
            "[Warn] runtime nil check `{name}` is a legacy dynamic pattern kept on an `(:open ...)` boundary; migrate to `Option<T>` (`match`, `if-let`, `.some?`/`.none?`) or `js-nullish?` at JS FFI boundaries"
          ),
        ))
      } else {
        Some((
          crate::snapshot::RUNTIME_TYPE_PREDICATE_ERROR,
          format!(
            "[Error] runtime nil check `{name}` is banned outside explicit `(:open :reflect)`/`(:open :decode)` boundaries; migrate to `Option<T>` (`match`, `if-let`, `.some?`/`.none?`), use `js-nullish?` at JS FFI boundaries, or annotate the open boundary with `(:open :reflect)`/`(:open :decode)`"
          ),
        ))
      }
    }
    "type-of" | "&type-of" | "data-view" | "bool?" | "number?" | "string?" | "tag?" | "symbol?" | "list?" | "map?" | "set?" | "fn?"
    | "struct?" | "&struct?" | "enum?" | "tuple?" | "buffer?" | "buf-list?" | "ref?" | "struct-def?" | "enum-def?" => {
      if allow_runtime_predicate_warning {
        Some((
          crate::snapshot::RUNTIME_TYPE_PREDICATE_WARNING,
          format!(
            "[Warn] runtime type check `{name}` relies on dynamic inspection on an `(:open ...)` boundary; prefer closed nominal `defenum`/`defstruct`/`EdnValue`/`JsonValue` with `match`, or `Any` (`any:downcast`) / `(Dyn Trait)`"
          ),
        ))
      } else {
        Some((
          crate::snapshot::RUNTIME_TYPE_PREDICATE_ERROR,
          format!(
            "[Error] runtime type check `{name}` relies on dynamic inspection and is banned outside explicit `(:open :reflect)`/`(:open :decode)` boundaries; prefer closed nominal `defenum`/`defstruct`/`EdnValue`/`JsonValue` with `match`, or `Any` (`any:downcast`) / `(Dyn Trait)`, or declare `(:open :reflect)`/`(:open :decode)` on an intentional open boundary"
          ),
        ))
      }
    }
    "::" => Some((
      crate::snapshot::LEGACY_DYNAMIC_STYLE_ERROR,
      "[Error] bare `::` constructs an anonymous enum value and is banned in user code; define a nominal `defenum` and use direct constructor syntax (e.g. `Enum :tag value` or `Result :ok value`)"
        .to_owned(),
    )),
    "?{}" => Some((
      crate::snapshot::LEGACY_DYNAMIC_STYLE_ERROR,
      "[Error] `?{}` constructs an anonymous struct value and is banned in user code; define a nominal `defstruct` and use direct constructor syntax (e.g. `Struct :field value`)"
        .to_owned(),
    )),
    "%{} _" => Some((
      crate::snapshot::LEGACY_DYNAMIC_STYLE_ERROR,
      "[Error] `%{} _` constructs an anonymous struct prototype and is banned in user code; define a nominal `defstruct` and use direct constructor syntax (`Struct :field value`)"
        .to_owned(),
    )),
    "assoc-in" => Some((
      crate::snapshot::DEPRECATED_CORE_CALL_WARNING,
      "[Warn] `assoc-in` is deprecated; prefer nominal `defstruct` with `.with` / `try-struct-assoc` or a typed recursive updater using `.assoc` / `.get` on `Map<K, V>`"
        .to_owned(),
    )),
    "update-in" => Some((
      crate::snapshot::DEPRECATED_CORE_CALL_WARNING,
      "[Warn] `update-in` is deprecated; prefer nominal `defstruct` with `.with` / `try-struct-assoc` or a typed recursive updater using `.assoc` / `.get` on `Map<K, V>`"
        .to_owned(),
    )),
    "get-in" => Some((
      crate::snapshot::DEPRECATED_CORE_CALL_WARNING,
      "[Warn] `get-in` is deprecated; prefer nominal `defstruct` field access (`(:field value)` / `value.:field`) or explicit `.get` / `match` chains on `Map<K, V>` / `List<T>`"
        .to_owned(),
    )),
    "dissoc-in" => Some((
      crate::snapshot::DEPRECATED_CORE_CALL_WARNING,
      "[Warn] `dissoc-in` is deprecated; prefer nominal `defstruct` with `Option<T>` fields or a typed recursive updater using `.dissoc` / `.assoc` on `Map<K, V>`"
        .to_owned(),
    )),
    "pairs-map" => Some((
      crate::snapshot::DEPRECATED_CORE_CALL_WARNING,
      "[Warn] `pairs-map` is deprecated; prefer typed `foldl` + `.assoc` (e.g. `foldl pairs init (fn (acc pair) ...)` with typed `Tuple<K, V>`)"
        .to_owned(),
    )),
    "apply" => Some((
      crate::snapshot::DEPRECATED_DYNAMIC_APPLY_WARNING,
      "[Warn] dynamic `apply` is deprecated; pass an explicit `List<T>` parameter or call functions directly with trailing `Option<T>` omission"
        .to_owned(),
    )),
    _ => None,
  }
}

pub(super) fn note_deprecated_user_variadic_defn(def_name: &str, location: Option<NodeLocation>, file_ns: &str) {
  if IN_LET_LAMBDA_RECHECK.with(Cell::get)
    || in_case_body_verification()
    || is_core_or_replay_ns(file_ns)
    || !should_emit_project_source_lint(file_ns)
  {
    return;
  }
  let Some(location) = location else {
    return;
  };
  if location.ns.as_ref() != file_ns || location.def.as_ref() == GENERATED_DEF {
    return;
  }
  push_advisory(LocatedWarning::new_with_detail(
    format!(
      "[Warn] variadic `& args` in `{def_name}` is deprecated for user functions; prefer an explicit `List<T>` parameter or trailing `Option<T>` omission (`defmacro` variadic `& args` remains supported)"
    ),
    location,
    Some(crate::snapshot::DEPRECATED_USER_VARIADIC_WARNING.to_owned()),
    None,
  ));
}

pub(super) fn is_concrete_non_nullable_type_inner(ty: &CalcitTypeAnnotation, visited_unions: &mut HashSet<String>) -> bool {
  match ty {
    CalcitTypeAnnotation::Bool
    | CalcitTypeAnnotation::Number
    | CalcitTypeAnnotation::Numeric(_)
    | CalcitTypeAnnotation::String
    | CalcitTypeAnnotation::Symbol
    | CalcitTypeAnnotation::Tag
    | CalcitTypeAnnotation::Unit
    | CalcitTypeAnnotation::List(_)
    | CalcitTypeAnnotation::Tuple(_)
    | CalcitTypeAnnotation::Map(_, _)
    | CalcitTypeAnnotation::Set(_)
    | CalcitTypeAnnotation::Buffer
    | CalcitTypeAnnotation::BufList
    | CalcitTypeAnnotation::CirruQuote
    | CalcitTypeAnnotation::Ref(_, _)
    | CalcitTypeAnnotation::StructValue(_)
    | CalcitTypeAnnotation::Struct(_, _)
    | CalcitTypeAnnotation::StructDef(_)
    | CalcitTypeAnnotation::EnumValue(_)
    | CalcitTypeAnnotation::Enum(_, _)
    | CalcitTypeAnnotation::EnumDef(_)
    | CalcitTypeAnnotation::Fn(_)
    | CalcitTypeAnnotation::DynFn
    | CalcitTypeAnnotation::Method
    | CalcitTypeAnnotation::Macro(_)
    | CalcitTypeAnnotation::Trait(_)
    | CalcitTypeAnnotation::TraitSet(_)
    | CalcitTypeAnnotation::DynTrait(_)
    | CalcitTypeAnnotation::FfiResource
    | CalcitTypeAnnotation::Any => true,
    CalcitTypeAnnotation::Custom(value) => {
      matches!(value.as_ref(), Calcit::Trait(_) | Calcit::Impl(_))
        || CalcitTypeAnnotation::custom_keyword_matches(value, "struct")
        || CalcitTypeAnnotation::custom_keyword_matches(value, "struct-def")
        || CalcitTypeAnnotation::custom_keyword_matches(value, "enum-def")
        || CalcitTypeAnnotation::custom_keyword_matches(value, "union-def")
        || CalcitTypeAnnotation::custom_keyword_matches(value, "trait")
        || CalcitTypeAnnotation::custom_keyword_matches(value, "impl")
    }
    CalcitTypeAnnotation::Never
    | CalcitTypeAnnotation::Dynamic
    | CalcitTypeAnnotation::Nil
    | CalcitTypeAnnotation::Nullable(_, _)
    | CalcitTypeAnnotation::TypeVar(_)
    | CalcitTypeAnnotation::TypeSlot(_)
    | CalcitTypeAnnotation::AssocType(_, _)
    | CalcitTypeAnnotation::Variadic(_)
    | CalcitTypeAnnotation::Syntax(_)
    | CalcitTypeAnnotation::JsObject => false,
    CalcitTypeAnnotation::TypeRef(name, _) => {
      if ty.resolve_to_enum().is_some() || ty.resolve_to_struct().is_some() || ty.resolve_to_fn().is_some() {
        return true;
      }
      if let Some(union_def) = ty.resolve_to_union() {
        if !visited_unions.insert(name.as_ref().to_owned()) {
          return true;
        }
        return union_def.checked_members().is_ok_and(|members| {
          !members.is_empty()
            && members
              .iter()
              .all(|m| is_concrete_non_nullable_type_inner(m.annotation.as_ref(), visited_unions))
        });
      }
      false
    }
  }
}

pub(super) fn is_concrete_non_nullable_type(ty: &CalcitTypeAnnotation) -> bool {
  is_concrete_non_nullable_type_inner(ty, &mut HashSet::new())
}

pub(super) enum NilPredicateTarget {
  AlreadyHandledBySpecificDiagnostic,
  ConcreteNonNullable(Arc<CalcitTypeAnnotation>),
  OpenOrNullable,
}

pub(super) fn classify_nil_predicate_target(arg: &Calcit, scope_types: &ScopeTypes) -> NilPredicateTarget {
  if let Calcit::Symbol { sym, .. } | Calcit::Local(CalcitLocal { sym, .. }) = arg
    && DATA_VIEW_GUARD_LOCALS.with(|locals| locals.borrow().contains(sym))
  {
    return NilPredicateTarget::AlreadyHandledBySpecificDiagnostic;
  }
  let Some(raw) = resolve_type_value(arg, scope_types) else {
    return NilPredicateTarget::OpenOrNullable;
  };
  if matches!(raw.as_ref(), CalcitTypeAnnotation::Nullable(_, calcit::NullableOrigin::JsHost)) {
    return NilPredicateTarget::AlreadyHandledBySpecificDiagnostic;
  }
  let expanded = CalcitTypeAnnotation::expand_schema_alias(&raw);
  if nominal_enum_type_name(raw.as_ref()).is_some() || nominal_enum_type_name(expanded.as_ref()).is_some() {
    return NilPredicateTarget::AlreadyHandledBySpecificDiagnostic;
  }
  if is_concrete_non_nullable_type(expanded.as_ref()) {
    NilPredicateTarget::ConcreteNonNullable(expanded)
  } else {
    NilPredicateTarget::OpenOrNullable
  }
}

pub(super) fn is_core_or_replay_ns(ns: &str) -> bool {
  calcit::is_bundled_core_ns(ns) || ns == "calcit.core-test-replay"
}

pub(super) fn note_legacy_nil_predicate_migration(
  name: &str,
  arg: &Calcit,
  scope_types: &ScopeTypes,
  location: Option<NodeLocation>,
  file_ns: &str,
) {
  if IN_LET_LAMBDA_RECHECK.with(Cell::get)
    || in_case_body_verification()
    || is_core_or_replay_ns(file_ns)
    || !should_emit_project_source_lint(file_ns)
  {
    return;
  }
  let Some(location) = location else {
    return;
  };
  if location.ns.as_ref() != file_ns || location.def.as_ref() == GENERATED_DEF {
    return;
  }
  match classify_nil_predicate_target(arg, scope_types) {
    NilPredicateTarget::AlreadyHandledBySpecificDiagnostic => {}
    NilPredicateTarget::ConcreteNonNullable(ty) => {
      let always_result = name == "non-nil?";
      let message = format!(
        "[Error] `{name}` on non-nullable type `{}` is always {always_result}; remove the dead nil check or model absence with `Option<T>`",
        ty.to_brief_string()
      );
      push_advisory(LocatedWarning::new_with_detail(
        message,
        location,
        Some(crate::snapshot::LEGACY_NIL_USAGE_ERROR.to_owned()),
        None,
      ));
    }
    NilPredicateTarget::OpenOrNullable => {
      note_legacy_migration_core_call(calcit::CORE_NS, name, Some(location), file_ns);
    }
  }
}

pub(super) fn note_legacy_fn_migration(
  info: &CalcitFn,
  processed_args: &CalcitList,
  scope_types: &ScopeTypes,
  call_location: Option<NodeLocation>,
  file_ns: &str,
) {
  if info.def_ns.as_ref() != calcit::CORE_NS {
    return;
  }
  if info.name.as_ref() == "nil->option" {
    // `nil->option` is already checked once during symbol/import resolution in
    // `preprocess_expr`, covering both direct calls and first-class references.
    return;
  }
  if info.name.as_ref() == "non-nil?"
    && let Ok(expanded) = type_inference::expand_literal_call_arguments(processed_args)
    && expanded.len() == 1
    && let Some(arg) = expanded.first()
  {
    note_legacy_nil_predicate_migration(info.name.as_ref(), arg, scope_types, call_location, file_ns);
    return;
  }
  note_legacy_migration_core_call(&info.def_ns, info.name.as_ref(), call_location, file_ns);
}

pub(super) fn note_legacy_migration_core_call(def_ns: &str, name: &str, location: Option<NodeLocation>, file_ns: &str) {
  if IN_LET_LAMBDA_RECHECK.with(Cell::get)
    || in_case_body_verification()
    || def_ns != calcit::CORE_NS
    || is_core_or_replay_ns(file_ns)
    || !should_emit_project_source_lint(file_ns)
  {
    return;
  }
  let Some(location) = location else {
    return;
  };
  if location.ns.as_ref() != file_ns || location.def.as_ref() == GENERATED_DEF {
    return;
  }
  let allow_runtime_predicate_warning = current_function_allows_runtime_type_predicates();
  let Some((code, message)) = legacy_migration_advisory_for_core_name(name, allow_runtime_predicate_warning) else {
    return;
  };
  push_advisory(LocatedWarning::new_with_detail(message, location, Some(code.to_owned()), None));
}

pub(super) fn lookup_calcit_at_coord<'a>(root: &'a Calcit, coord: &[u16]) -> Option<&'a Calcit> {
  let mut cursor = root;
  for &index in coord {
    let Calcit::List(items) = cursor else {
      return None;
    };
    cursor = items.get(index as usize)?;
  }
  Some(cursor)
}

pub(super) fn calcit_head_matches_core_name(node: &Calcit, target_name: &str) -> bool {
  let Calcit::List(items) = node else {
    return false;
  };
  match items.first() {
    Some(Calcit::Proc(proc)) => proc.as_ref() == target_name,
    Some(Calcit::Symbol { sym, .. }) => {
      let name = sym.as_ref();
      name == target_name || name.strip_prefix("calcit.core/") == Some(target_name)
    }
    Some(Calcit::Import(import)) => import.ns.as_ref() == calcit::CORE_NS && import.def.as_ref() == target_name,
    _ => false,
  }
}

pub(super) fn find_list_ptr_coord(
  node: &Calcit,
  target: &Arc<CalcitList>,
  target_head: &str,
  coord: &mut Vec<u16>,
) -> Option<Vec<u16>> {
  let Calcit::List(items) = node else {
    return None;
  };
  if Arc::ptr_eq(items, target) && calcit_head_matches_core_name(node, target_head) {
    return Some(coord.clone());
  }
  for (idx, child) in items.iter().enumerate() {
    let Ok(index) = u16::try_from(idx) else {
      continue;
    };
    coord.push(index);
    if let Some(found) = find_list_ptr_coord(child, target, target_head, coord) {
      return Some(found);
    }
    coord.pop();
  }
  None
}

pub(super) fn find_list_location_in_call_stack(
  xs: &Arc<CalcitList>,
  target_head: &str,
  call_stack: &CallStackList,
  file_ns: &str,
) -> Option<NodeLocation> {
  let frame = call_stack
    .0
    .iter()
    .find(|frame| matches!(frame.kind, StackKind::Fn) && frame.ns.as_ref() == file_ns && frame.def.as_ref() != GENERATED_DEF)?;
  let mut coord = vec![];
  find_list_ptr_coord(&frame.code, xs, target_head, &mut coord)
    .map(|found| NodeLocation::new(frame.ns.clone(), frame.def.clone(), Arc::from(found)))
}

pub(super) fn find_proc_call_location_in_source(proc_name: &str, processed_args: &CalcitList, file_ns: &str) -> Option<NodeLocation> {
  let arg_location = processed_args.iter().find_map(|arg| {
    find_calcit_location_matching(arg, |location| {
      location.def.as_ref() != GENERATED_DEF && location.ns.as_ref() != calcit::CORE_NS
    })
    .filter(|location| location.ns.as_ref() == file_ns)
  })?;
  let def_code = program::lookup_def_code(&arg_location.ns, &arg_location.def)?;
  // `Calcit::Proc` carries no location of its own; walking up the operand coordinate
  // finds the exact source call naming `proc_name` while ignoring macro-synthesized
  // checks such as `nil?` inside `either` or direct `Enum :variant` constructors.
  for prefix_len in (0..arg_location.coord.len()).rev() {
    let candidate_coord = &arg_location.coord[..prefix_len];
    if let Some(node) = lookup_calcit_at_coord(&def_code, candidate_coord)
      && calcit_head_matches_core_name(node, proc_name)
    {
      return Some(NodeLocation::new(
        arg_location.ns.clone(),
        arg_location.def.clone(),
        Arc::new(candidate_coord.to_vec()),
      ));
    }
  }
  None
}

pub(super) struct ProcCallSite<'a> {
  pub(super) call_location: Option<NodeLocation>,
  pub(super) call_stack: &'a CallStackList,
  pub(super) scope_types: &'a ScopeTypes,
  pub(super) file_ns: &'a str,
}

pub(super) fn note_legacy_proc_migration(
  proc: &CalcitProc,
  xs: &Arc<CalcitList>,
  _head: &Calcit,
  raw_args: &CalcitList,
  processed_args: &CalcitList,
  site: ProcCallSite<'_>,
) {
  let ProcCallSite {
    call_location,
    call_stack,
    scope_types,
    file_ns,
  } = site;
  if is_core_or_replay_ns(file_ns)
    || !should_emit_project_source_lint(file_ns)
    || legacy_migration_advisory_for_core_name(proc.as_ref(), current_function_allows_runtime_type_predicates()).is_none()
  {
    return;
  }
  let location = call_location
    .or_else(|| find_list_location_in_call_stack(xs, proc.as_ref(), call_stack, file_ns))
    .or_else(|| find_proc_call_location_in_source(proc.as_ref(), raw_args, file_ns));
  if *proc == CalcitProc::NilQuestion
    && let Ok(expanded) = type_inference::expand_literal_call_arguments(processed_args)
    && expanded.len() == 1
    && let Some(arg) = expanded.first()
  {
    note_legacy_nil_predicate_migration(proc.as_ref(), arg, scope_types, location, file_ns);
    return;
  }
  note_legacy_migration_core_call(calcit::CORE_NS, proc.as_ref(), location, file_ns);
}

pub(super) fn warn_on_direct_option_helper_call(
  info: &CalcitFn,
  head: &Calcit,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  // Core's own tests call the helpers on purpose, also when
  // `scripts/run-core-tests.mjs` replays them as `calcit.core-test-replay`.
  if info.def_ns.as_ref() != calcit::CORE_NS || file_ns.starts_with(calcit::CORE_NS) || !should_emit_project_source_lint(file_ns) {
    return;
  }
  let Some(method) = option_helper_method(info.name.as_ref()) else {
    return;
  };
  let Some(location) = head.get_location() else {
    return;
  };
  if location.ns.as_ref() != file_ns || location.def.as_ref() == GENERATED_DEF {
    return;
  }
  gen_check_warning_with_location_code(
    format!(
      "[Error] `{}` is the internal helper behind the Option method `{method}`; call `opt {method} …` instead. `calcit fix --rule core-option-method-v1` rewrites calls whose receiver is a proven Option",
      info.name
    ),
    "E_OPTION_HELPER_CALL",
    location,
    check_warnings,
  );
}

/// Where an Option nil check points: the value itself, or for a call such as
/// `(lookup k)`, which carries no location of its own, the call expression.
pub(super) fn option_check_location(value: &Calcit) -> Option<NodeLocation> {
  value.get_location().or_else(|| match value {
    Calcit::List(items) => derive_list_call_expr_location(items),
    _ => None,
  })
}

pub(super) fn report_option_nil_check(what: String, location: NodeLocation) {
  if IN_GENERATED_SPECIALIZATION.with(Cell::get) {
    return;
  }
  push_advisory(LocatedWarning::new_with_detail(
    format!("[Error] {what}; `None` is a value, not nil. Use `.some?` / `.none?`, `if-let` / `match`, or `.unwrap-or` for a default"),
    location,
    Some(crate::snapshot::OPTION_NIL_CHECK_ERROR.to_owned()),
    None,
  ));
}

/// Blocking since 0.36.0 (#2124): the check and the run preflight fail on it,
/// like `E_BROAD_TYPE`. Only project namespaces are checked.
pub(super) fn report_option_erased_to_nil(shape: &str, file_ns: &str, location: NodeLocation) {
  let rewrite = option_erasure_rewrite(&location);
  let message = match &rewrite {
    Some(_) => format!(
      "[Error] {shape} turns an Option back into nil in {file_ns}; its consumer only tests the value, so a `match` on the Option gives the same results for Some nil, Some false and None and still evaluates the fallback only when it is needed (see hint)"
    ),
    None => format!("[Error] {shape} turns an Option back into nil in {file_ns}; {OPTION_ERASED_GUIDANCE}"),
  };
  push_advisory(LocatedWarning::new_with_detail(
    message,
    location,
    Some(crate::snapshot::OPTION_ERASED_ERROR.to_owned()),
    rewrite,
  ));
}

/// A rewrite of the consumer of an Option erased to nil that keeps every
/// result, offered only for consumers that merely test nil directly: `nil?`
/// and `non-nil?`. `C (.unwrap-or x nil)` becomes
/// `match x ((:some v) C[v]) ((:none) C[nil])`, where `C[nil]` simplifies to
/// `true` or `false`.
pub(super) fn option_erasure_rewrite(location: &NodeLocation) -> Option<String> {
  let code = program::lookup_def_code(&location.ns, &location.def)?;
  // Forms from the definition root down to the reported node.
  let mut chain = vec![code];
  for index in location.coord.iter() {
    let Calcit::List(items) = chain.last()? else { break };
    let child = items.get(*index as usize)?.to_owned();
    chain.push(child);
  }
  let erasure_index = chain
    .iter()
    .rposition(|form| is_unwrap_or_nil_form(form) || is_none_nil_match(form))?;
  let erased = &chain[erasure_index];
  let consumer = chain.get(erasure_index.checked_sub(1)?)?;
  let Calcit::List(consumer_items) = consumer else { return None };
  // The erased value must be the tested argument.
  if !consumer_items.get(1).is_some_and(|item| same_form(item, erased)) {
    return None;
  }
  // A local or project function named `nil?` would compute something else.
  if source_form_head_is_core(consumer) != Some(true) {
    return None;
  }
  // Loaded source already resolves core procs and syntax, such as `nil?`.
  let head = match consumer_items.first()? {
    Calcit::Symbol { sym, .. } => sym.to_string(),
    Calcit::Syntax(syntax, _) => syntax.as_ref().to_owned(),
    Calcit::Proc(proc) => proc.as_ref().to_owned(),
    _ => return None,
  };
  let rest = consumer_items.iter().skip(2).map(calcit_source_cirru).collect::<Option<Vec<_>>>()?;
  let leaf = |value: &str| Cirru::Leaf(Arc::from(value));
  let call = |head: &str, args: Vec<Cirru>| Cirru::List(std::iter::once(leaf(head)).chain(args).collect());
  // What the consumer makes of a payload `v`, and of the nil it got for None.
  let consume = |value: Cirru| -> Option<(Cirru, Cirru)> {
    match (head.as_str(), rest.as_slice()) {
      ("nil?", []) => Some((call("nil?", vec![value]), leaf("true"))),
      ("non-nil?", []) => Some((call("non-nil?", vec![value]), leaf("false"))),
      _ => None,
    }
  };
  let (subject, binding, payload) = erased_option_parts(erased)?;
  // The consumer's other arguments move into the `:some` branch, so the
  // payload name must not capture a name they use.
  let rest_symbols = rest.iter().flat_map(cirru_leaves).collect::<HashSet<_>>();
  let binding = match binding {
    Some(name) if rest_symbols.contains(name.as_str()) => return None,
    Some(name) => name,
    None => std::iter::once("v".to_owned())
      .chain((1..).map(|n| format!("v{n}")))
      .find(|name| !rest_symbols.contains(name.as_str()))?,
  };
  let (some_body, none_body) = consume(payload.unwrap_or_else(|| leaf(&binding)))?;
  let rewrite = Cirru::List(vec![
    leaf("match"),
    subject,
    Cirru::List(vec![Cirru::List(vec![leaf(":some"), leaf(&binding)]), some_body]),
    Cirru::List(vec![Cirru::List(vec![leaf(":none")]), none_body]),
  ]);
  let before = cirru_parser::format_expr_one_liner(&calcit_source_cirru(consumer)?).ok()?;
  let after = cirru_parser::format_expr_one_liner(&rewrite).ok()?;
  Some(format!("rewrite `{before}` as `{after}`"))
}

/// `match x ((:some v) body) ((:none) nil)` with exactly these two branches.
pub(super) fn is_none_nil_match(form: &Calcit) -> bool {
  let Calcit::List(items) = form else { return false };
  items.len() == 4
    && is_match_form_head(items.first())
    && items.iter().skip(2).filter(|branch| is_none_nil_branch(branch)).count() == 1
    && items.iter().skip(2).any(|branch| some_branch_parts(branch).is_some())
}

pub(super) fn is_match_form_head(head: Option<&Calcit>) -> bool {
  match head {
    Some(Calcit::Syntax(CalcitSyntax::Match, _)) => true,
    Some(Calcit::Symbol { sym, .. }) => sym.as_ref() == "match",
    _ => false,
  }
}

/// The binding name and body of a `(:some v) body` branch.
pub(super) fn some_branch_parts(branch: &Calcit) -> Option<(String, &Calcit)> {
  let Calcit::List(pair) = branch else { return None };
  let Calcit::List(pattern) = pair.first()? else { return None };
  if pair.len() != 2 || pattern.len() != 2 || !matches!(pattern.first(), Some(Calcit::Tag(tag)) if tag.ref_str() == "some") {
    return None;
  }
  let Some(Calcit::Symbol { sym, .. }) = pattern.get(1) else {
    return None;
  };
  Some((sym.to_string(), pair.get(1)?))
}

/// The Option subject, the payload name a `match` binds, and the value its
/// `:some` branch produces. `.unwrap-or` produces the payload itself.
pub(super) fn erased_option_parts(erased: &Calcit) -> Option<(Cirru, Option<String>, Option<Cirru>)> {
  let Calcit::List(items) = erased else { return None };
  if is_match_form_head(items.first()) {
    let (name, body) = items.iter().skip(2).find_map(some_branch_parts)?;
    return Some((calcit_source_cirru(items.get(1)?)?, Some(name), Some(calcit_source_cirru(body)?)));
  }
  // `.unwrap-or x nil`, `option:unwrap-or x nil` or the postfix `x .unwrap-or nil`.
  let postfix = matches!(items.get(1), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == ".unwrap-or")
    || matches!(items.get(1), Some(Calcit::Method(name, _)) if name.as_ref() == "unwrap-or");
  let subject = if postfix { items.first()? } else { items.get(1)? };
  Some((calcit_source_cirru(subject)?, None, None))
}

pub(super) fn calcit_source_cirru(form: &Calcit) -> Option<Cirru> {
  crate::data::cirru::calcit_to_cirru(form).ok()
}

pub(super) fn cirru_leaves(node: &Cirru) -> Vec<String> {
  match node {
    Cirru::Leaf(leaf) => vec![leaf.to_string()],
    Cirru::List(items) => items.iter().flat_map(cirru_leaves).collect(),
  }
}

pub(super) fn same_form(a: &Calcit, b: &Calcit) -> bool {
  match (a, b) {
    (Calcit::List(x), Calcit::List(y)) => Arc::ptr_eq(x, y) || x == y,
    _ => a == b,
  }
}

pub(super) const OPTION_ERASED_GUIDANCE: &str = "keep the Option and pass it on, handle both variants with `match`, or choose a concrete default. nil may still be passed directly to a JS host call or a `JsNullish` parameter, or returned from a function declared to return `JsNullish`";

/// The `(:none) nil` branch of a `match` on an Option is the same erasure as
/// `.unwrap-or … nil`; the `:some` branch usually returns the payload.
pub(super) fn warn_on_option_none_branch_erased_to_nil(tag: &Calcit, value: &Calcit, file_ns: &str, call_stack: &CallStackList) {
  if file_ns.starts_with(calcit::CORE_NS) || !should_emit_project_source_lint(file_ns) || option_to_nil_is_host_boundary() {
    return;
  }
  let shape = "`match … (:none) nil`";
  // A branch written in a macro body is reported once on the macro, not on the
  // subject each call site passes in.
  if let Some(origin) = macro_erasure_origin(call_stack, is_none_nil_branch, tag.get_location()) {
    report_macro_option_erased_to_nil(shape, origin, call_stack);
    return;
  }
  let Some(location) = tag
    .get_location()
    .or_else(|| source_location_in_namespace(value, file_ns))
    .filter(|location| location.ns.as_ref() == file_ns && location.def.as_ref() != GENERATED_DEF)
  else {
    return;
  };
  report_option_erased_to_nil(shape, file_ns, location);
}

/// Where in a project macro an erasure was written.
pub(super) struct MacroErasureOrigin {
  pub(super) macro_name: String,
  pub(super) location: NodeLocation,
  /// A source coordinate among the macro call's arguments.
  pub(super) call_site: Option<NodeLocation>,
  /// How many erasing forms of this shape the macro body has; the location names the first.
  pub(super) forms_in_body: usize,
}

/// Finds the innermost macro whose body, not its call arguments, produced the
/// erasing form, and reports it only when that macro belongs to the project. Forms the caller passed in stay attributed to the
/// call site, so a `match` written inside `defcomp` is not blamed on Respo.
pub(super) fn macro_erasure_origin(
  call_stack: &CallStackList,
  is_erasure: fn(&Calcit) -> bool,
  known_location: Option<NodeLocation>,
) -> Option<MacroErasureOrigin> {
  for frame in call_stack.0.iter() {
    match frame.kind {
      // Another definition compiled on demand starts here; macros further out
      // belong to the definition that referenced it.
      StackKind::Fn => return None,
      StackKind::Macro => {}
      _ => continue,
    }
    if frame.ns.starts_with(calcit::CORE_NS) {
      continue;
    }
    // Passed in as an argument: an outer macro may have written it, otherwise
    // the scan ends without an origin and the caller keeps the report.
    if frame.args.iter().any(|arg| contains_form(arg, is_erasure)) {
      continue;
    }
    // A dependency's macro is reported when that library itself is checked.
    if !should_emit_project_source_lint(&frame.ns) {
      return None;
    }
    let code = program::lookup_def_code(&frame.ns, &frame.def);
    let forms_in_body = code.as_ref().map(|code| count_forms(code, is_erasure)).unwrap_or(0);
    let location = known_location
      .filter(|location| location.ns == frame.ns && location.def == frame.def)
      .or_else(|| {
        let mut path = vec![];
        find_form_path(code.as_ref()?, is_erasure, &mut path)
          .then(|| NodeLocation::new(frame.ns.clone(), frame.def.clone(), Arc::new(path)))
      })
      .unwrap_or_else(|| NodeLocation::new(frame.ns.clone(), frame.def.clone(), Arc::new(vec![])));
    // The call form's own coordinate first, so calls without arguments stay distinct.
    let is_source = |location: &NodeLocation| location.def.as_ref() != GENERATED_DEF;
    let call_site = find_calcit_location_matching(&frame.code, is_source)
      .or_else(|| frame.args.iter().find_map(|arg| find_calcit_location_matching(arg, is_source)));
    return Some(MacroErasureOrigin {
      macro_name: format!("{}/{}", frame.ns, frame.def),
      location,
      call_site,
      forms_in_body,
    });
  }
  None
}

pub(super) fn count_forms(value: &Calcit, matches: fn(&Calcit) -> bool) -> usize {
  let nested = match value {
    Calcit::List(items) => items.iter().map(|item| count_forms(item, matches)).sum(),
    _ => 0,
  };
  usize::from(matches(value)) + nested
}

pub(super) fn contains_form(value: &Calcit, matches: fn(&Calcit) -> bool) -> bool {
  matches(value) || matches!(value, Calcit::List(items) if items.iter().any(|item| contains_form(item, matches)))
}

/// Depth-first path to the first matching form, in snapshot coordinates.
pub(super) fn find_form_path(value: &Calcit, matches: fn(&Calcit) -> bool, path: &mut Vec<u16>) -> bool {
  if matches(value) {
    return true;
  }
  if let Calcit::List(items) = value {
    for (idx, item) in items.iter().enumerate() {
      path.push(idx as u16);
      if find_form_path(item, matches, path) {
        return true;
      }
      path.pop();
    }
  }
  false
}

pub(super) fn is_nil_form(value: &Calcit) -> bool {
  matches!(value, Calcit::Nil) || matches!(value, Calcit::Symbol { sym, .. } if sym.as_ref() == "nil")
}

/// `(:none) nil` as written in source, before preprocessing.
pub(super) fn is_none_nil_branch(value: &Calcit) -> bool {
  let Calcit::List(items) = value else {
    return false;
  };
  items.len() == 2
    && items.get(1).is_some_and(is_nil_form)
    && matches!(items.first(), Some(Calcit::List(pattern)) if pattern.len() == 1 && matches!(pattern.first(), Some(Calcit::Tag(tag)) if tag.ref_str() == "none"))
}

/// `.unwrap-or x nil`, `option:unwrap-or x nil` or the postfix `x .unwrap-or nil`.
pub(super) fn is_unwrap_or_nil_form(value: &Calcit) -> bool {
  let Calcit::List(items) = value else {
    return false;
  };
  items.len() == 3
    && items.get(2).is_some_and(is_nil_form)
    && items.iter().take(2).any(|item| match item {
      Calcit::Symbol { sym, .. } => matches!(sym.as_ref(), ".unwrap-or" | "option:unwrap-or" | "calcit.core/option:unwrap-or"),
      Calcit::Method(name, _) => name.as_ref() == "unwrap-or",
      _ => false,
    })
}

/// One note per macro body: the first call site and the number of distinct
/// call sites point at where to start checking the callers.
pub(super) fn report_macro_option_erased_to_nil(shape: &str, origin: MacroErasureOrigin, call_stack: &CallStackList) {
  let key = format!("{shape}@{}", origin.location);
  let call_site = origin
    .call_site
    .as_ref()
    .map(NodeLocation::to_string)
    .or_else(|| {
      call_stack
        .0
        .iter()
        .find(|frame| !matches!(frame.kind, StackKind::Macro))
        .map(|frame| format!("{}/{}", frame.ns, frame.def))
    })
    .unwrap_or_else(|| "an unknown call site".to_owned());
  let mut sites = MACRO_ERASURE_SITES.lock().expect("lock macro erasure sites");
  let expanded = sites.entry(key).or_default();
  if !expanded.contains(&call_site) {
    expanded.push(call_site);
  }
  let count = expanded.len();
  let first = expanded[0].clone();
  drop(sites);
  let expansions = if count == 1 {
    format!("expanded at {first}")
  } else {
    format!("expanded at {count} call sites, first at {first}")
  };
  let forms = if origin.forms_in_body > 1 {
    format!(
      "; the macro body has {} such forms, this location is the first",
      origin.forms_in_body
    )
  } else {
    String::new()
  };
  let message = format!(
    "[Error] {shape} in the body of macro `{}` turns an Option back into nil wherever it is expanded ({expansions}{forms}); fix it once in the macro: {OPTION_ERASED_GUIDANCE}",
    origin.macro_name
  );
  let advisory = LocatedWarning::new_with_detail(
    message,
    origin.location,
    Some(crate::snapshot::OPTION_ERASED_ERROR.to_owned()),
    None,
  );
  let mut list = ADVISORIES.lock().expect("lock advisories");
  if let Some(existing) = list
    .iter_mut()
    .find(|item| item.code() == advisory.code() && item.location() == advisory.location())
  {
    *existing = advisory;
  } else {
    list.push(advisory);
  }
}

/// `source_location` is the condition as written, used when the processed
/// value has no coordinate of its own (for example a lowered `(get m k)`).
#[cfg(test)]
pub(super) fn warn_on_nominal_enum_truthiness(
  value: &Calcit,
  source_location: Option<NodeLocation>,
  scope_types: &ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  if file_ns == calcit::CORE_NS {
    return;
  }
  let Some(value_type) = resolve_type_value(value, scope_types) else {
    return;
  };
  let Some(enum_name) = nominal_enum_type_name(value_type.as_ref()) else {
    return;
  };

  if enum_name == "Option"
    && should_emit_project_source_lint(file_ns)
    && let Some(location) = option_check_location(value).or(source_location)
  {
    report_option_nil_check(
      format!("an Option value is used as a condition (`if` / `when` / `or` / `and`) in {file_ns} and is always truthy"),
      location,
    );
    return;
  }
  let guidance = if enum_name == "Option" {
    "use `.some?`, `.none?`, or native `match`; `None` is a truthy nominal value"
  } else {
    "use native `match` to select a nominal enum variant explicitly"
  };
  let message = format!(
    "[Error] nominal enum `{enum_name}` is used directly as an `if` condition in {file_ns}; this can silently select the truthy branch; {guidance}"
  );
  if let Some(location) = value.get_location() {
    gen_check_warning_with_location_code(message, "E_NOMINAL_ENUM_LEGACY_USE", location, check_warnings);
  } else {
    gen_check_warning_code(message, "E_NOMINAL_ENUM_LEGACY_USE", file_ns, check_warnings);
  }
}

/// Short label for a condition type that can never be nil or false, so an
/// `if` over it always selects the then branch under legacy truthiness.
pub(super) fn constant_truthy_type_label(value_type: &CalcitTypeAnnotation) -> Option<&'static str> {
  match value_type {
    CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => Some("Number"),
    CalcitTypeAnnotation::String => Some("String"),
    CalcitTypeAnnotation::List(_) => Some("List"),
    CalcitTypeAnnotation::Tuple(_) => Some("Tuple"),
    CalcitTypeAnnotation::Map(..) => Some("Map"),
    CalcitTypeAnnotation::Set(_) => Some("Set"),
    CalcitTypeAnnotation::StructValue(_) | CalcitTypeAnnotation::Struct(..) => Some("Struct"),
    CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn => Some("Fn"),
    _ => None,
  }
}

/// Enforce strict `Bool` conditions in `if` (and macros that expand into it) (#2881).
pub(super) fn check_if_condition_is_bool(
  head_ns: &str,
  raw_cond: &Calcit,
  cond_form: &Calcit,
  source_location: Option<NodeLocation>,
  ctx: &PreprocessContext,
) {
  let scope_types = &*ctx.scope_types;
  let file_ns = ctx.file_ns;
  let call_stack = ctx.call_stack;
  let check_warnings = ctx.check_warnings;
  let raw_type = resolve_type_value(cond_form, scope_types);
  let expanded_type = raw_type.as_ref().map(CalcitTypeAnnotation::expand_schema_alias);
  if matches!(
    expanded_type.as_deref(),
    Some(CalcitTypeAnnotation::Bool | CalcitTypeAnnotation::Never)
  ) {
    return;
  }

  let best_location = match raw_cond {
    Calcit::List(items) => derive_list_call_expr_location(items),
    _ => raw_cond.get_location(),
  }
  .or_else(|| source_location_in_namespace(cond_form, file_ns))
  .filter(|location| location.ns.as_ref() == file_ns && location.def.as_ref() != GENERATED_DEF)
  .or_else(|| source_location.clone());

  if let Some(enum_name) = raw_type
    .as_deref()
    .and_then(nominal_enum_type_name)
    .or_else(|| expanded_type.as_deref().and_then(nominal_enum_type_name))
  {
    if enum_name == "Option"
      && should_emit_project_source_lint(file_ns)
      && let Some(location) = option_check_location(cond_form).or_else(|| best_location.clone())
    {
      report_option_nil_check(
        format!("an Option value is used as a condition (`if` / `when` / `or` / `and`) in {file_ns} and is always truthy"),
        location,
      );
      return;
    }
    let guidance = if enum_name == "Option" {
      "use `.some?`, `.none?`, or native `match`; `None` is a truthy nominal value"
    } else {
      "use native `match` to select a nominal enum variant explicitly"
    };
    let message = format!(
      "[Error] nominal enum `{enum_name}` is used directly as an `if` condition in {file_ns}; this can silently select the truthy branch; {guidance}"
    );
    gen_check_warning_code_at(message, "E_NOMINAL_ENUM_LEGACY_USE", file_ns, best_location, check_warnings);
    return;
  }

  if let Some(expanded) = expanded_type.as_deref()
    && let Some(label) = constant_truthy_type_label(expanded)
  {
    let guidance = match label {
      "Number" => "compare explicitly, e.g. `(> n 0)` or `(= n 0)`; `0` is truthy",
      "String" => "use `blank?` or `(= s |)`; an empty string is truthy",
      "List" | "Map" | "Set" => "use `empty?`; an empty collection is truthy",
      _ => "test the property you mean explicitly; this value is never nil or false",
    };
    let message = if head_ns == calcit::CORE_NS
      && let Some(op) = call_stack
        .0
        .iter()
        .find(|frame| matches!(frame.kind, StackKind::Macro))
        .filter(|frame| frame.ns.as_ref() == calcit::CORE_NS && matches!(frame.def.as_ref(), "and" | "or"))
        .map(|frame| frame.def.as_ref())
    {
      format!("[Error] `{op}` operand has type {label}, expected `Bool` in {file_ns}; {guidance}")
    } else {
      format!(
        "[Error] condition has type {label}, which is never nil or false, so this branch is always taken in {file_ns}; {guidance}"
      )
    };
    gen_check_warning_code_at(message, "E_CONSTANT_TRUTHY_CONDITION", file_ns, best_location, check_warnings);
    return;
  }

  let (type_label, guidance) = match expanded_type.as_deref() {
    Some(CalcitTypeAnnotation::Dynamic) => (
      "Dynamic".to_owned(),
      "narrow or decode to `Bool` before branching, e.g. with `(bool? x)` or `(= x true)`",
    ),
    Some(CalcitTypeAnnotation::Nil) => (
      "Nil".to_owned(),
      "conditions require `Bool`; use `false`, `nil?`, or `non-nil?` instead of bare `nil`",
    ),
    Some(CalcitTypeAnnotation::Unit) => (
      "Unit".to_owned(),
      "conditions require `Bool`; replace `Unit` with an explicit `Bool` predicate",
    ),
    Some(CalcitTypeAnnotation::Nullable(..)) => (
      expanded_type
        .as_ref()
        .map(|ty| ty.to_brief_string())
        .unwrap_or_else(|| "Nullable".to_owned()),
      "test explicitly with `non-nil?` / `nil?`, or migrate to `Option` with `match`",
    ),
    Some(other) if union_types::union_of_type(other).is_some() => (
      other.to_brief_string(),
      "conditions require `Bool`; use `match` on the union variants to compute a `Bool`",
    ),
    Some(CalcitTypeAnnotation::TypeVar(_)) => (
      expanded_type
        .as_ref()
        .map(|ty| ty.to_brief_string())
        .unwrap_or_else(|| "TypeVar".to_owned()),
      "conditions require `Bool`; pass a `Bool` predicate or constrain the type",
    ),
    Some(other) => (
      other.to_brief_string(),
      "conditions in `if` / `when` / `when-not` / `if-not` / `and` / `or` must have type `Bool`",
    ),
    None => (
      "unknown type".to_owned(),
      "conditions in `if` / `when` / `when-not` / `if-not` / `and` / `or` must have proven type `Bool` (for `Dynamic`, narrow with `(bool? x)` or `(= x true)`)",
    ),
  };
  let message = format!("[Error] condition has type `{type_label}`, expected `Bool` in {file_ns}; {guidance}");
  gen_check_warning_code_at(message, "E_NON_BOOL_CONDITION", file_ns, best_location, check_warnings);
}

/// `cond` with no final `true` pair would fall through to nil; report it at
/// the call with a code and the fix, before the macro's own bare `raise` (#2651).
/// Malformed pairs are left to the macro's pair checks.
pub(super) fn reject_cond_without_default(
  macro_info: &crate::calcit::CalcitMacro,
  args: &CalcitList,
  call_location: Option<NodeLocation>,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if macro_info.def_ns.as_ref() != calcit::CORE_NS || macro_info.name.as_ref() != "cond" {
    return Ok(());
  }
  let Some(Calcit::List(last)) = args.iter().last() else {
    return Ok(());
  };
  if last.len() != 2 || args.iter().any(|pair| !matches!(pair, Calcit::List(pair) if pair.len() == 2)) {
    return Ok(());
  }
  if matches!(last.first(), Some(Calcit::Bool(true))) {
    return Ok(());
  }
  let mut error = CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Syntax,
    format!(
      "`cond` needs a final `true` branch so that no value falls through to nil, but the last of its {} branch(es) tests another condition",
      args.len()
    ),
    "E_COND_MISSING_DEFAULT",
    call_stack,
    call_location.or_else(|| last.first().and_then(Calcit::get_location)),
  );
  error.hint = Some(
    "Add `true <fallback>` as the last pair, e.g. `true 0`; when no other case can happen, write `true $ raise |unreachable` so the exit is explicit."
      .into(),
  );
  Err(error)
}

pub(super) const LEGACY_DEFIMPL_NAME_ERROR: &str = "E_LEGACY_DEFIMPL_NAME";

/// `defimpl T Trait …` names the struct or enum it implements: a local bound to
/// a struct/enum definition, or a top-level one. The retired
/// `defimpl ImplName Trait …` named the implementation instead.
pub(super) fn reject_legacy_defimpl_name(
  args: &CalcitList,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
  call_location: Option<crate::calcit::NodeLocation>,
) -> Result<(), CalcitErr> {
  let Some(Calcit::Symbol { sym: name, .. }) = args.first() else {
    return Ok(());
  };
  let names_type = if scope_defs.contains(name) {
    match scope_types.get(name).map(AsRef::as_ref) {
      Some(CalcitTypeAnnotation::StructDef(_) | CalcitTypeAnnotation::EnumDef(_)) => true,
      // A local without a known type still names a value written in scope,
      // never the implementation being defined.
      Some(annotation) => matches!(annotation, CalcitTypeAnnotation::Dynamic),
      // `Impl $ defimpl Impl Trait …` sees its own binding before it has a type.
      None => false,
    }
  } else {
    program::names_nominal_type_definition(file_ns, name)
  };
  if names_type {
    return Ok(());
  }
  let trait_name = match args.get(1) {
    Some(Calcit::Symbol { sym, .. }) => sym.to_string(),
    _ => String::from("Trait"),
  };
  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Syntax,
    format!(
      "`defimpl {name} {trait_name} …` names the struct or enum it implements, and `{name}` is not one. The form `defimpl ImplName Trait` is retired: write `defimpl T {trait_name} …` with the type `T`, and at the top level list the trait on the type with `(:impls {trait_name})`"
    ),
    LEGACY_DEFIMPL_NAME_ERROR,
    call_stack,
    call_location,
  ))
}

pub(super) struct DefimplMethodContext {
  pub(super) methods: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
}

thread_local! {
  pub(super) static DEFIMPL_METHOD_CONTEXT: RefCell<Option<Arc<DefimplMethodContext>>> = const { RefCell::new(None) };
}

pub(super) struct DefimplContextScope {
  pub(super) previous: Option<Arc<DefimplMethodContext>>,
}

impl DefimplContextScope {
  pub(super) fn enter(context: Option<Arc<DefimplMethodContext>>) -> Self {
    Self {
      previous: DEFIMPL_METHOD_CONTEXT.with(|cell| cell.replace(context)),
    }
  }
}

impl Drop for DefimplContextScope {
  fn drop(&mut self) {
    DEFIMPL_METHOD_CONTEXT.with(|cell| *cell.borrow_mut() = self.previous.take());
  }
}

pub(super) struct DefimplSelfTarget {
  pub(super) self_type: Arc<CalcitTypeAnnotation>,
  pub(super) generics: Vec<Arc<str>>,
  pub(super) where_bounds: Vec<crate::calcit::CalcitGenericBound>,
}

pub(super) fn resolve_defimpl_self_type(
  type_expr: &Calcit,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &ScopeTypes,
  file_ns: &str,
) -> Option<DefimplSelfTarget> {
  let generic_vars = |generics: &[Arc<str>]| -> Arc<Vec<Arc<CalcitTypeAnnotation>>> {
    Arc::new(
      generics
        .iter()
        .map(|g| Arc::new(CalcitTypeAnnotation::TypeVar(g.clone())))
        .collect(),
    )
  };
  if let Calcit::Symbol { sym, .. } = type_expr
    && scope_defs.contains(sym)
  {
    return match scope_types.get(sym).map(AsRef::as_ref) {
      Some(CalcitTypeAnnotation::StructDef(sd)) => Some(DefimplSelfTarget {
        self_type: Arc::new(CalcitTypeAnnotation::Struct(sd.clone(), generic_vars(&sd.generics))),
        generics: sd.generics.as_ref().clone(),
        where_bounds: sd.where_bounds.as_ref().clone(),
      }),
      Some(CalcitTypeAnnotation::EnumDef(ed)) => Some(DefimplSelfTarget {
        self_type: Arc::new(CalcitTypeAnnotation::Enum(ed.clone(), generic_vars(ed.generics()))),
        generics: ed.generics().to_vec(),
        where_bounds: ed.where_bounds().to_vec(),
      }),
      _ => None,
    };
  }
  let (target_ns, target_def) = match type_expr {
    Calcit::Import(import) => (import.ns.clone(), import.def.clone()),
    Calcit::Symbol { sym, .. } => program::resolve_type_name_in_ns(file_ns, sym)?,
    _ => return None,
  };
  let qualify_bounds = |bounds: &[crate::calcit::CalcitGenericBound]| -> Vec<crate::calcit::CalcitGenericBound> {
    bounds
      .iter()
      .map(|bound| {
        let traits = bound
          .traits
          .iter()
          .map(|trait_ref| {
            if trait_ref.definition_ref.is_some()
              || !trait_ref.methods.is_empty()
              || crate::calcit::type_annotation::family_of_bound_trait(trait_ref).is_some()
            {
              return trait_ref.clone();
            }
            let raw_name = trait_ref.name.ref_str();
            let (trait_ns, trait_name) = if let Some((ns, name)) = raw_name.rsplit_once('/') {
              let resolved_ns = program::lookup_ns_target_in_import(&target_ns, ns).unwrap_or_else(|| Arc::from(ns));
              (resolved_ns, Arc::from(name))
            } else if program::has_def_code(&target_ns, raw_name) {
              (target_ns.clone(), Arc::from(raw_name))
            } else if let Some(imported_ns) = program::lookup_def_target_in_import(&target_ns, raw_name) {
              (imported_ns, Arc::from(raw_name))
            } else if program::has_def_code(calcit::CORE_NS, raw_name) {
              (Arc::from(calcit::CORE_NS), Arc::from(raw_name))
            } else {
              return trait_ref.clone();
            };
            lookup_source_backed_trait_def(&trait_ns, &trait_name)
              .map(|resolved| Arc::new(resolved.with_definition_ref(&trait_ns, &trait_name)))
              .unwrap_or_else(|| Arc::new(CalcitTrait::new_reference(&format!("{trait_ns}/{trait_name}"))))
          })
          .collect();
        crate::calcit::CalcitGenericBound {
          name: bound.name.clone(),
          traits: Arc::new(traits),
        }
      })
      .collect()
  };
  let ref_name: Arc<str> = Arc::from(format!("{target_ns}/{target_def}"));
  let base_ref = CalcitTypeAnnotation::TypeRef(ref_name.clone(), Arc::new(vec![]));
  if let Some(sd) = base_ref.resolve_to_struct() {
    return Some(DefimplSelfTarget {
      self_type: Arc::new(CalcitTypeAnnotation::TypeRef(ref_name, generic_vars(&sd.generics))),
      generics: sd.generics.as_ref().clone(),
      where_bounds: qualify_bounds(&sd.where_bounds),
    });
  }
  if let Some(ed) = base_ref.resolve_to_enum() {
    return Some(DefimplSelfTarget {
      self_type: Arc::new(CalcitTypeAnnotation::TypeRef(ref_name, generic_vars(ed.generics()))),
      generics: ed.generics().to_vec(),
      where_bounds: qualify_bounds(ed.where_bounds()),
    });
  }
  match resolve_program_value_for_preprocess(&target_ns, &target_def, None) {
    Some(Calcit::StructDef(sd)) => Some(DefimplSelfTarget {
      self_type: Arc::new(CalcitTypeAnnotation::TypeRef(ref_name, generic_vars(&sd.generics))),
      generics: sd.generics.as_ref().clone(),
      where_bounds: qualify_bounds(&sd.where_bounds),
    }),
    Some(Calcit::EnumDef(ed)) => Some(DefimplSelfTarget {
      self_type: Arc::new(CalcitTypeAnnotation::TypeRef(ref_name, generic_vars(ed.generics()))),
      generics: ed.generics().to_vec(),
      where_bounds: qualify_bounds(ed.where_bounds()),
    }),
    _ if program::names_nominal_type_definition(&target_ns, &target_def) => Some(DefimplSelfTarget {
      self_type: Arc::new(CalcitTypeAnnotation::TypeRef(ref_name, Arc::new(vec![]))),
      generics: vec![],
      where_bounds: vec![],
    }),
    _ => None,
  }
}

pub(super) fn resolve_defimpl_method_context(
  args: &CalcitList,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &ScopeTypes,
  file_ns: &str,
) -> Option<Arc<DefimplMethodContext>> {
  let DefimplSelfTarget {
    self_type: implementing_type,
    generics: impl_generics,
    where_bounds: impl_where_bounds,
  } = resolve_defimpl_self_type(args.first()?, scope_defs, scope_types, file_ns)?;
  let trait_expr = args.get(1)?;
  let trait_def = if let Calcit::Symbol { sym, .. } = trait_expr
    && scope_defs.contains(sym)
  {
    scope_types.get(sym).and_then(|t| t.as_trait_definition()).cloned().map(Arc::new)
  } else {
    let (trait_ns, trait_def_name) = resolve_trait_reference_target(trait_expr, file_ns)?;
    lookup_source_backed_trait_def(&trait_ns, &trait_def_name).map(|t| Arc::new(t.with_definition_ref(&trait_ns, &trait_def_name)))
  }?;

  let mut assoc_bindings: Vec<(EdnTag, Arc<CalcitTypeAnnotation>)> = Vec::new();
  for clause in args.iter().skip(2) {
    let Calcit::List(list) = clause else { continue };
    if matches!(list.first(), Some(Calcit::Tag(tag)) if tag.ref_str() == "types") {
      for binding in list.iter().skip(1) {
        let Calcit::List(pair) = binding else { continue };
        let (Some(raw_name), Some(raw_type)) = (pair.first(), pair.get(1)) else {
          continue;
        };
        let assoc_name = match raw_name {
          Calcit::Symbol { sym, .. } | Calcit::Str(sym) => EdnTag::new(sym.trim_start_matches('\'')),
          Calcit::Tag(tag) => tag.clone(),
          _ => continue,
        };
        let qualified_type_form = crate::builtins::meta::qualify_trait_member_type_form(raw_type, file_ns);
        let assoc_ty = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(&qualified_type_form, &impl_generics);
        assoc_bindings.push((assoc_name, assoc_ty));
      }
    }
  }

  let mut bindings = HashMap::new();
  bindings.insert(Arc::from("Self"), implementing_type);
  let mut methods = HashMap::new();
  for (idx, method_tag) in trait_def.methods.iter().enumerate() {
    let Some(method_type) = trait_def.method_types.get(idx) else {
      continue;
    };
    let qualified = resolve_trait_method_type(&trait_def, method_type.clone());
    let method_sig_generics: Vec<Arc<str>> = match qualified.as_ref() {
      CalcitTypeAnnotation::Fn(sig) => sig.generics.as_ref().clone(),
      _ => vec![],
    };
    let mut method_renames: HashMap<Arc<str>, Arc<str>> = HashMap::new();
    let mut method_rename_types: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
    let mut occupied: HashSet<Arc<str>> = impl_generics.iter().cloned().chain(method_sig_generics.iter().cloned()).collect();
    for g in &method_sig_generics {
      if g.as_ref() != "Self" && impl_generics.contains(g) {
        let mut idx_suffix = 0usize;
        let fresh: Arc<str> = loop {
          let candidate: Arc<str> = if idx_suffix == 0 {
            Arc::from(format!("{g}#method"))
          } else {
            Arc::from(format!("{g}#method_{idx_suffix}"))
          };
          idx_suffix += 1;
          if occupied.insert(candidate.clone()) {
            break candidate;
          }
        };
        method_renames.insert(g.clone(), fresh.clone());
        method_rename_types.insert(g.clone(), Arc::new(CalcitTypeAnnotation::TypeVar(fresh)));
      }
    }
    let renamed_qualified = if method_rename_types.is_empty() {
      qualified
    } else {
      qualified.substitute_type_vars(&method_rename_types)
    };
    let with_assoc = crate::builtins::structs::substitute_self_assoc_types(&renamed_qualified, &assoc_bindings);
    let substituted = with_assoc.substitute_type_vars(&bindings);
    let final_type = match substituted.as_ref() {
      CalcitTypeAnnotation::Fn(sig)
        if sig.generics.iter().any(|g| g.as_ref() == "Self") || !impl_generics.is_empty() || !impl_where_bounds.is_empty() =>
      {
        let mut updated = sig.as_ref().clone();
        let mut merged_generics = Vec::new();
        for g in &impl_generics {
          if g.as_ref() != "Self" && !merged_generics.contains(g) {
            merged_generics.push(g.clone());
          }
        }
        for g in sig.generics.iter() {
          if g.as_ref() != "Self" {
            let renamed = method_renames.get(g).cloned().unwrap_or_else(|| g.clone());
            if !merged_generics.contains(&renamed) {
              merged_generics.push(renamed);
            }
          }
        }
        updated.generics = Arc::new(merged_generics);
        let renamed_sig_bounds: Vec<crate::calcit::CalcitGenericBound> = sig
          .where_bounds
          .iter()
          .map(|b| crate::calcit::CalcitGenericBound {
            name: method_renames.get(&b.name).cloned().unwrap_or_else(|| b.name.clone()),
            traits: b.traits.clone(),
          })
          .collect();
        if !impl_where_bounds.is_empty() || !method_renames.is_empty() {
          let mut merged_bounds = impl_where_bounds.clone();
          for b in renamed_sig_bounds {
            if !merged_bounds.contains(&b) {
              merged_bounds.push(b);
            }
          }
          updated.where_bounds = Arc::new(merged_bounds);
        }
        Arc::new(CalcitTypeAnnotation::Fn(Arc::new(updated)))
      }
      _ => substituted,
    };
    methods.insert(Arc::from(method_tag.ref_str()), final_type);
  }
  (!methods.is_empty()).then(|| Arc::new(DefimplMethodContext { methods }))
}

pub(super) fn reject_legacy_trait_method_tag_syntax(
  macro_info: &crate::calcit::CalcitMacro,
  args: &CalcitList,
  file_ns: &str,
  def_name: &str,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if file_ns == calcit::CORE_NS {
    return Ok(());
  }

  if macro_info.def_ns.as_ref() != calcit::CORE_NS {
    return Ok(());
  }

  // External-object traits intentionally use `:field` entries for typed
  // property access. Their CodeEntry metadata opts them into this shape.
  let trait_name = if macro_info.name.as_ref() == "deftrait" {
    args.first().and_then(parse_trait_name_from_source).map(|name| name.to_string())
  } else {
    None
  };
  let source_name = trait_name.as_deref().unwrap_or(def_name);

  if macro_name_is_external_object(macro_info, file_ns, source_name) {
    return Ok(());
  }

  let (macro_name, pair_start_idx) = match macro_info.name.as_ref() {
    "deftrait" => ("deftrait", 1),
    "defimpl" => ("defimpl", 2),
    _ => return Ok(()),
  };

  for entry in args.iter().skip(pair_start_idx) {
    let Calcit::List(pair) = entry else {
      continue;
    };

    let Some(Calcit::Tag(method_name)) = pair.first() else {
      continue;
    };
    if method_name.ref_str() == "types" {
      continue;
    }

    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "`{macro_name}` method key `:{method_name}` in {file_ns}/{source_name} is retired; use `.{method_name}` instead (external-object `:field` remains supported)"
      ),
      "E_LEGACY_TRAIT_METHOD_KEY",
      call_stack,
      entry.get_location(),
    ));
  }
  Ok(())
}

pub(super) fn macro_name_is_external_object(macro_info: &crate::calcit::CalcitMacro, file_ns: &str, def_name: &str) -> bool {
  if macro_info.name.as_ref() != "deftrait" {
    return false;
  }
  trait_definition_is_external_object(file_ns, def_name)
}

pub(super) fn trait_definition_is_external_object(file_ns: &str, def_name: &str) -> bool {
  let metadata_external = js_ffi::definition_is_external_object(file_ns, def_name);
  metadata_external
    || program::lookup_def_code(file_ns, def_name)
      .and_then(|code| resolve_trait_def_from_source_code(&code, file_ns))
      .is_some_and(|trait_def| trait_def.member_kinds.contains(&CalcitTraitMemberKind::Field))
}

pub(super) fn extract_hint_fn_legacy_clause_name(form: &Calcit) -> Option<&str> {
  match form {
    Calcit::Symbol { sym, .. } => match sym.as_ref() {
      "return-type" => Some("return-type"),
      "generics" => Some("generics"),
      "type-vars" => Some("type-vars"),
      _ => None,
    },
    Calcit::Import(CalcitImport { def, .. }) => match def.as_ref() {
      "return-type" => Some("return-type"),
      "generics" => Some("generics"),
      "type-vars" => Some("type-vars"),
      _ => None,
    },
    _ => None,
  }
}

pub(super) fn warn_on_method_name_conflict(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  if file_ns == calcit::CORE_NS {
    return;
  }

  let Calcit::Method(method_name, calcit::MethodKind::Invoke(inferred) | calcit::MethodKind::ExternalInvoke(inferred)) = head else {
    return;
  };

  let Some(receiver) = args.first() else {
    return;
  };

  let Some(type_value) = resolve_type_value(receiver, scope_types)
    .or_else(|| (!matches!(inferred.as_ref(), calcit::CalcitTypeAnnotation::Dynamic)).then(|| inferred.clone()))
  else {
    return;
  };

  let candidates = if let Some(traits) = trait_list_for_receiver(type_value.as_ref(), scope_types) {
    match resolve_trait_method(&traits, method_name.as_ref()) {
      TraitMethodResolution::Ambiguous(candidates) => candidates
        .iter()
        .map(|candidate| candidate.trait_def.origin_label())
        .collect::<Vec<_>>(),
      TraitMethodResolution::Invalid(error) => {
        let message = format!("[Error] method `.{method_name}` cannot use invalid trait metadata in {file_ns}/{def_name}: {error}");
        if let Some(loc) = head.get_location().or_else(|| receiver.get_location()) {
          gen_check_warning_with_location_code(message, "E_TRAIT_METADATA_INVALID", loc, check_warnings);
        } else {
          gen_check_warning_code(message, "E_TRAIT_METADATA_INVALID", file_ns, check_warnings);
        }
        return;
      }
      _ => return,
    }
  } else {
    let Some(impl_values) = get_impls_from_type(type_value.as_ref()) else {
      return;
    };
    match resolve_impl_method(type_value.as_ref(), &impl_values, method_name.as_ref()) {
      ImplMethodResolution::Ambiguous(candidates) => candidates.iter().map(impl_candidate_origin).collect::<Vec<_>>(),
      _ => return,
    }
  };

  let message = format!(
    "[Error] method `.{}` has multiple origin candidates ({}) in {}/{}; ambiguous method dispatch is rejected, use `&trait-call` to disambiguate",
    method_name,
    candidates.join(", "),
    file_ns,
    def_name,
  );

  if let Some(loc) = head.get_location().or_else(|| receiver.get_location()) {
    gen_check_warning_with_location_code(message, "E_AMBIGUOUS_METHOD_DISPATCH", loc, check_warnings);
  } else {
    gen_check_warning_code(message, "E_AMBIGUOUS_METHOD_DISPATCH", file_ns, check_warnings);
  }
}
