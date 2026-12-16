use super::super::*;

/// Method names removed in 0.29.0 whose old behaviour is easy to mistake for the
/// obvious one. Returns the migration guidance for a receiver that used to
/// resolve the name through its core method table.
pub(in super::super) fn retired_method_migration(receiver: &CalcitTypeAnnotation, method_name: &str) -> Option<&'static str> {
  use CalcitTypeAnnotation as T;
  match (receiver, method_name) {
    (T::List(_), "join") => {
      Some("`.join` returned a List with the separator inserted; use `.intersperse` for that List, or `.join-string` to build a String")
    }
    (T::Map(_, _), "values") => Some(
      "`.values` returned the de-duplicated values as a Set; use `.distinct-values` for that Set (the function form is `distinct-values`)",
    ),
    (T::List(_), "contains?") => {
      Some("`.contains?` checked a List position, not an element; use `.contains-index?` for a position or `.includes?` for an element")
    }
    (T::String, "contains?") => Some(
      "`.contains?` checked a String scalar position, not a substring; use `.contains-index?` for a position or `.includes?` for a substring",
    ),
    (T::Number, "round?") => {
      Some("`.round?` was a same-implementation alias; use `.integer?` (the function `round?` was removed in 0.31.0; use `integer?`)")
    }
    (T::List(_), "reduce") => Some("`.reduce` was a same-implementation alias; use `.fold`"),
    (T::List(_), "bind") => Some("`.bind` was a same-implementation alias; use `.flat-map`"),
    (T::List(_), "join-str") => Some("`.join-str` was a same-implementation alias; use `.join-string`"),
    (T::List(_), "nth") => Some("`.nth` was a same-implementation alias; use `.get`, which returns Option<T>"),
    (T::Map(_, _), "mappend") => Some("`.mappend` was a same-implementation alias; use `.merge`"),
    (T::Map(_, _), "map-kv") => Some(
      "`.map-kv` was removed in 0.41.0; use `.filter-map-kv` and return `MapEntryDecision :keep key value` or `MapEntryDecision :drop` from the callback",
    ),
    (T::List(_), "add") => Some("`.add` was a single-item alias of `.append`; use `.append` (or `.concat` to join two Lists)"),
    (T::List(_) | T::Map(_, _) | T::Set(_), "count") => Some("`.count` was a same-implementation alias; use `.len`"),
    (T::Map(_, _), "add") => Some(
      "`.add` took a two-item List entry and only checked its length; use `.assoc` with a separate key and value, which checks both types",
    ),
    (T::Set(_), "add") => Some("`.add` was a same-implementation alias; use `.include`"),
    (T::Set(_), "mappend") => Some("`.mappend` was a same-implementation alias; use `.union`"),
    (T::Map(_, _), "contains?") => {
      Some("`.contains?` checked a Map key; use `.contains-key?` (the function `contains?` still accepts a Map)")
    }
    (T::Map(_, _), "includes?") => Some("`.includes?` checked a Map value, not a key; use `.contains-value?`"),
    (T::Set(_), "contains?") => {
      Some("`.contains?` was a same-implementation alias; use `.includes?` (the function `contains?` still accepts a Set)")
    }
    (T::String, "count") => Some(
      "`.count` was a same-implementation alias; use `.len`, which also counts Unicode scalars (the function `count` still accepts a String)",
    ),
    (T::String, "parse-json") => Some(
      "`.parse-json` returned open `Result<Dynamic, String>` and was removed in 0.62.0; use `json:parse` (Result<JsonValue, String>) with `try-decode-map-as` / `decode-map-as`",
    ),
    (T::String, "parse-cirru-edn") => Some(
      "`.parse-cirru-edn` returned open `Result<Dynamic, String>` and was removed in 0.62.0; use `edn:parse` (Result<EdnValue, String>) or typed `try-parse-cirru-edn-as` / `parse-cirru-edn-as`",
    ),
    (T::List(_) | T::Map(_, _), "get-in") => Some(
      "`.get-in` was removed in 0.65.0; prefer nominal `defstruct` field access (`(:field value)`) or explicit `.get` / `match` chains on `Map<K, V>` / `List<T>`",
    ),
    (T::List(_), "pairs-map") => Some(
      "`.pairs-map` was removed in 0.65.0; prefer typed `foldl` + `.assoc` (e.g. `foldl pairs init (fn (acc pair) ...)` with typed `Tuple<K, V>`) or `&list:to-map`",
    ),
    _ => retired_core_struct_method_migration(receiver, method_name),
  }
}

/// Report a retired method before its arguments are checked, in every type
/// mode, so a callback written for the old method cannot fail first. Both the
/// postfix and the prefix method forms share this guard.
pub(in super::super) fn reject_retired_method_call(
  receiver: &CalcitTypeAnnotation,
  method_name: &str,
  call_stack: &CallStackList,
  location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  // A method the receiver's impl table still provides, or one a core trait
  // still reaches, is not retired for this receiver.
  let expected = format!(".{method_name}");
  if retired_trait_reachable_method_migration(receiver, method_name).is_some()
    || static_method_descriptors(receiver).is_some_and(|methods| methods.iter().any(|method| method.name == expected))
  {
    return Ok(());
  }
  let Some(migration) = retired_method_migration(receiver, method_name) else {
    return Ok(());
  };
  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!("method `.{method_name}` for {} was retired: {migration}", describe_type(receiver)),
    "E_RETIRED_METHOD",
    call_stack,
    location,
  ))
}

/// Retired inherent methods that a core trait impl still provides for the same
/// receiver. A direct call on a concrete receiver reports the migration, while
/// trait-bound calls and the prefix function keep dispatching through the impl.
pub(in super::super) fn retired_trait_reachable_method_migration(
  receiver: &CalcitTypeAnnotation,
  method_name: &str,
) -> Option<&'static str> {
  match (receiver, method_name) {
    (
      CalcitTypeAnnotation::String | CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Map(_, _) | CalcitTypeAnnotation::Set(_),
      "count",
    )
    | (CalcitTypeAnnotation::List(_), "add" | "nth")
    | (CalcitTypeAnnotation::Map(_, _), "includes?") => retired_method_migration(receiver, method_name),
    _ => None,
  }
}

/// Same-implementation effect aliases removed from core nominal structs in 0.29.0.
pub(in super::super) fn retired_core_struct_method_migration(
  receiver: &CalcitTypeAnnotation,
  method_name: &str,
) -> Option<&'static str> {
  let is_core = |name: &str| {
    let qualified = format!("calcit.core/{name}");
    if let CalcitTypeAnnotation::TypeRef(type_name, _) = receiver {
      return type_name.as_ref() == qualified;
    }
    receiver.resolve_to_struct().is_some_and(|base| {
      base.definition_ref.as_deref() == Some(qualified.as_str()) || (base.definition_ref.is_none() && base.name.ref_str() == name)
    })
  };
  match method_name {
    "write-text" if is_core("FsPath") => Some("`.write-text` was a same-implementation alias; use `.write-text!`"),
    "resolve" if is_core("FfiResponse") => Some("`.resolve` was a same-implementation alias; use `.resolve!`"),
    "reject" if is_core("FfiResponse") => Some("`.reject` was a same-implementation alias; use `.reject!`"),
    "cancel" if is_core("FfiTask") => Some("`.cancel` was a same-implementation alias; use `.cancel!`"),
    "cancel-with" if is_core("FfiTask") => Some("`.cancel-with` was a same-implementation alias; use `.cancel-with!`"),
    _ => None,
  }
}

pub(in super::super) fn append_string_method_receiver_hint(mut message: String, method_name: &str, type_desc: &str) -> String {
  let replacement = match method_name {
    "trim" => "trim",
    "blank?" => "blank?",
    _ => return message,
  };
  message.push_str(&format!(
    ". String API hint: `.{method_name}` requires a String receiver, but this receiver was inferred as `{type_desc}`; fix or narrow the receiver type, or use `({replacement} receiver)` for direct argument-type diagnostics"
  ));
  message
}

pub(in super::super) fn validate_method_call(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  // Only validate Method(Invoke) calls
  let Calcit::Method(method_name, calcit::MethodKind::Invoke(inferred_receiver_type)) = head else {
    return Ok(());
  };

  // Need receiver to validate
  let Some(receiver) = args.first() else {
    return Ok(());
  };

  // Trait declarations encode a member signature as `deftrait T .show :fn`.
  // The temporary Dynamic method receiver and the trailing tag are syntax, not
  // a value-level method call, so the trait declaration owns its validation.
  if matches!(inferred_receiver_type.as_ref(), CalcitTypeAnnotation::Dynamic) && matches!(receiver, Calcit::Tag(_)) {
    return Ok(());
  }

  // Get receiver type
  // Postfix method rewriting records the receiver type on the method itself.
  // Literals do not always carry a separately resolvable type in `ScopeTypes`,
  // so prefer that evidence and only fall back to resolving the expression.
  let type_value = resolve_type_value(receiver, scope_types).unwrap_or_else(|| inferred_receiver_type.clone());

  if REQUIRE_ASSERTION_PROOF.with(Cell::get) {
    if let Some(signature) = type_inference::method_call_signature(head, args, scope_types) {
      let mut signature = signature.as_ref().clone();
      if let Some(bindings) = method_receiver_bindings(&type_value, &signature, Some(scope_types)) {
        Arc::make_mut(&mut signature.generics).extend(bindings.keys().cloned());
      }
      // Query metadata specializes a receiver for display. Invocation proof
      // must instead bind the original method against every actual input.
      reject_strict_unproven_generic_relation(head, args, &signature, scope_types, file_ns, call_stack, head.get_location())?;
    } else {
      let contract = scoped_static_method_contract(type_value.as_ref(), method_name, scope_types);
      if let Some(mut arg_types) = contract.arg_types {
        arg_types.insert(0, type_value.clone());
        let signature = CalcitFnTypeAnnotation {
          open_reason: Default::default(),
          cases: Default::default(),
          guard: None,
          arg_types,
          runtime_arity: None,
          return_type: contract.return_type.unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone()),
          rest_type: contract.rest_type,
          generics: Arc::new(contract.generics.into_iter().map(Arc::from).collect()),
          where_bounds: Arc::new(vec![]),
          fn_kind: SchemaKind::Fn,
          features: Arc::new(HashSet::new()),
        };
        reject_strict_unproven_generic_relation(head, args, &signature, scope_types, file_ns, call_stack, head.get_location())?;
      }
    }
  }

  if let Some(traits) = trait_list_for_receiver(type_value.as_ref(), scope_types) {
    let method_str = method_name.as_ref();
    match resolve_trait_method(&traits, method_str) {
      TraitMethodResolution::Selected(_) => return Ok(()),
      TraitMethodResolution::Ambiguous(candidates) => {
        let origins = candidates
          .iter()
          .map(|candidate| candidate.trait_def.origin_label())
          .collect::<Vec<_>>()
          .join(", ");
        return Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Type,
          format!(
            "ambiguous strict method `.{method_name}` is declared by {origins}; use `&trait-call Trait :{method_name} receiver ...` to select a nominal trait origin"
          ),
          "E_AMBIGUOUS_TRAIT_METHOD",
          call_stack,
          head.get_location(),
        ));
      }
      TraitMethodResolution::Invalid(error) => {
        return Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Type,
          error,
          "E_INVALID_TRAIT_SCHEMA",
          call_stack,
          head.get_location(),
        ));
      }
      TraitMethodResolution::Missing => {}
    }

    let methods_list = collect_trait_method_names(&traits).join(" ");
    let type_desc = describe_type(type_value.as_ref());
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Type,
        append_string_method_receiver_hint(
          format!("unknown method `.{method_name}` for {type_desc}. Available methods: {methods_list}"),
          method_name,
          &type_desc,
        ),
        call_stack,
        head.get_location(),
      )
      .with_code("E_UNKNOWN_METHOD"),
    );
  }

  // `Show` is opt-in even while the core implementation tables are still
  // bootstrapping. Without this explicit branch, a primitive receiver can
  // have no resolved impl table yet and method validation would skip it.
  if method_name.as_ref() == "show"
    && static_method_descriptors(type_value.as_ref()).is_some_and(|methods| methods.iter().all(|method| method.name != ".show"))
  {
    let type_desc = describe_type(type_value.as_ref());
    return Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!(
        "unknown method `.show` for {type_desc}. Show is opt-in; attach an explicit `defimpl ... calcit.core/Show` implementation, or use `.debug` for the built-in diagnostic representation"
      ),
      call_stack,
      head.get_location(),
    ).with_code("E_SHOW_NOT_IMPLEMENTED"));
  }

  // String keeps its core `Countable` impl so `count` and trait-bound calls still
  // work, which would otherwise resolve the retired `.count` through that impl.
  if let Some(migration) = retired_trait_reachable_method_migration(type_value.as_ref(), method_name) {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "method `.{method_name}` for {} was retired: {migration}",
        describe_type(type_value.as_ref())
      ),
      "E_RETIRED_METHOD",
      call_stack,
      head.get_location(),
    ));
  }

  // Get impl structs for the type
  let Some(impl_values) = get_impls_from_type(&type_value) else {
    return Ok(()); // No impl struct, skip validation
  };

  // Check if method exists in the impls
  let method_str = method_name.as_ref();
  match resolve_impl_method(type_value.as_ref(), &impl_values, method_str) {
    ImplMethodResolution::Selected(candidate)
      if strict_types_enabled()
        && should_emit_project_source_lint(file_ns)
        && candidate.impl_value.is_inherent()
        && !is_builtin_method_candidate(type_value.as_ref(), &candidate) =>
    {
      return Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        format!(
          "strict method `.{method_name}` resolves only through originless legacy impl bag `{}`; define a nominal trait with `deftrait`/`defimpl`, or call a typed named function directly",
          candidate.impl_value.name()
        ),
        "E_ORIGINLESS_METHOD_DISPATCH",
        call_stack,
        head.get_location(),
      ));
    }
    ImplMethodResolution::Selected(candidate) => {
      reject_unproven_struct_update(candidate.entry, args, scope_types, file_ns, call_stack)?;
      return Ok(());
    }
    ImplMethodResolution::Ambiguous(candidates) => {
      return Err(ambiguous_impl_method_error(
        method_str,
        &candidates,
        call_stack,
        head.get_location(),
      ));
    }
    ImplMethodResolution::Missing => {}
  }

  // A named receiver type whose definition failed to load resolves from source
  // without its attached impls; report the load failure, not a missing method (#1712).
  if let CalcitTypeAnnotation::TypeRef(name, _) = type_value.as_ref()
    && let Some((ns, def)) = name.trim_start_matches('\'').trim_start_matches(':').rsplit_once('/')
    && let Err(error) = runner::evaluate_symbol_from_program(def, ns, None, &CallStackList::default())
  {
    return Err(
      CalcitErr::use_msg_stack_location(
        error.kind,
        format!(
          "method `.{method_name}` cannot be resolved because receiver type `{ns}/{def}` failed to load: {}",
          error.msg
        ),
        call_stack,
        head.get_location(),
      )
      .with_code("E_METHOD_RECEIVER_LOAD_FAILED"),
    );
  }

  // Method not found, generate error
  let mut methods = vec![];
  for struct_def in impl_values.iter() {
    for field in struct_def.fields().iter() {
      methods.push(field.to_string());
    }
  }
  let methods_list = methods.join(" ");
  let type_desc = describe_type(type_value.as_ref());
  if let Some(migration) = retired_method_migration(type_value.as_ref(), method_name) {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!("method `.{method_name}` for {type_desc} was retired: {migration}"),
      "E_RETIRED_METHOD",
      call_stack,
      head.get_location(),
    ));
  }
  Err(
    CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      append_string_method_receiver_hint(
        format!("unknown method `.{method_name}` for {type_desc}. Available methods: {methods_list}"),
        method_name,
        &type_desc,
      ),
      call_stack,
      head.get_location(),
    )
    .with_code("E_UNKNOWN_METHOD"),
  )
}

/// Check if a type annotation represents a callable type (function or method)
pub(in super::super) fn is_callable_type(type_ann: &CalcitTypeAnnotation) -> bool {
  match type_ann {
    CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn => true,
    CalcitTypeAnnotation::Nullable(_, NullableOrigin::Inferred) => false,
    CalcitTypeAnnotation::Dynamic => true,
    CalcitTypeAnnotation::TypeRef(_, _) | CalcitTypeAnnotation::TypeSlot(_) => type_ann.resolve_to_nonoptional_fn().is_some(),
    _ => false,
  }
}

/// Calling a value whose static type is Dynamic passes every check and fails
/// at runtime when it is not a function; require a `fn?` test or a decoded Fn
/// type first, as `E_DYNAMIC_METHOD_DISPATCH` does for methods. JS FFI
/// definitions keep calling host functions directly.
pub(in super::super) fn warn_on_dynamic_call_head(
  head: &Calcit,
  scope_types: &ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  if file_ns.starts_with(calcit::CORE_NS) || !should_emit_project_source_lint(file_ns) || current_function_has_js_ffi_feature() {
    return;
  }
  let (head_type, location, label) = match head {
    Calcit::Local(local) => {
      let head_type = if matches!(*local.type_info, CalcitTypeAnnotation::Dynamic) {
        scope_types.get(&local.sym).cloned()
      } else {
        Some(local.type_info.clone())
      };
      (head_type, head.get_location(), format!("variable `{}`", local.sym))
    }
    Calcit::List(items) => (
      infer_type_from_expr(head, scope_types),
      // A resolved import head drops its coordinate; an operand still carries one.
      derive_list_call_expr_location(items).or_else(|| items.iter().skip(1).find_map(derive_call_expr_location)),
      "the result of the head expression".to_owned(),
    ),
    _ => return,
  };
  if !matches!(head_type.as_deref(), Some(CalcitTypeAnnotation::Dynamic)) {
    return;
  }
  // A head without a source coordinate in this namespace was produced by a macro.
  let Some(location) = location.filter(|location| location.ns.as_ref() == file_ns && location.def.as_ref() != GENERATED_DEF) else {
    return;
  };
  let message = format!(
    "[Error] calling {label}, whose type is Dynamic, in {file_ns}; it fails at runtime unless it is a function: narrow it with `(if (fn? f) (f ...) ...)` or give it an Fn schema"
  );
  gen_check_warning_with_location_code(message, "E_DYNAMIC_CALL", location, check_warnings);
}

/// Check if an expression's inferred type is callable, and warn if not
pub(in super::super) fn check_callable_type(
  expr: &Calcit,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  // Skip check for expressions that are obviously callable at runtime
  match expr {
    // These are always callable
    Calcit::Fn { .. }
    | Calcit::Proc(..)
    | Calcit::Registered { .. }
    | Calcit::Method(_, _)
    | Calcit::RawCode(..)
    | Calcit::Symbol { .. } => (),

    // Untyped external JS imports retain their existing explicit host boundary.
    Calcit::Import(import) if matches!(import.info.as_ref(), ImportInfo::JsDefault { .. }) => (),

    // For List expressions, check if it's a function call that returns a callable
    Calcit::List(_) => {
      if let Some(type_ann) = infer_type_from_expr(expr, scope_types)
        && !is_callable_type(&type_ann)
      {
        let type_desc = describe_type(&type_ann);
        gen_check_warning_code(
          format!("[Error] trying to call a non-function value of type {type_desc}. Expression: `{expr}`, at {file_ns}/{def_name}"),
          "E_CALL_NON_FUNCTION",
          file_ns,
          check_warnings,
        );
      }
    }

    // For Local variables, check their type info
    Calcit::Local(local) => {
      let type_ann = if matches!(*local.type_info, CalcitTypeAnnotation::Dynamic) {
        scope_types.get(&local.sym).map(|t| t.as_ref()).unwrap_or(&*local.type_info)
      } else {
        &*local.type_info
      };
      if !is_callable_type(type_ann) {
        let type_desc = describe_type(type_ann);
        gen_check_warning_code(
          format!(
            "[Error] trying to call variable `{}` of non-function type {type_desc}, at {file_ns}/{def_name}",
            local.sym
          ),
          "E_CALL_NON_FUNCTION",
          file_ns,
          check_warnings,
        );
      }
    }

    // Other types are definitely not callable
    _ => {
      if let Some(type_ann) = infer_type_from_expr(expr, scope_types)
        && !is_callable_type(&type_ann)
      {
        let type_desc = describe_type(&type_ann);
        gen_check_warning_code(
          format!("[Error] trying to call a non-function value of type {type_desc}. Expression: `{expr}`, at {file_ns}/{def_name}"),
          "E_CALL_NON_FUNCTION",
          file_ns,
          check_warnings,
        );
      }
    }
  }
}
