use super::super::*;
use super::codec_forms::qualify_decoder_type_form;

/// Reject retired `:any`, anonymous enum, and forbidden `Nil` type forms in one check.
pub(super) fn reject_legacy_type_forms(
  form: &Calcit,
  position: &str,
  file_ns: &str,
  call_stack: &CallStackList,
  location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  reject_retired_any_type_form(form, position, call_stack, location.clone())?;
  reject_forbidden_nil_type_form(form, position, file_ns, call_stack, location)
}

pub(super) fn should_emit_legacy_syntax_advisory(head_ns: &str, file_ns: &str) -> bool {
  head_ns != calcit::CORE_NS
    && !is_core_or_replay_ns(file_ns)
    && should_emit_project_source_lint(file_ns)
    && !session::with_session(|s| s.flags.in_let_lambda_recheck.get())
    && !in_case_body_verification()
}

pub(super) fn resolve_advisory_location(
  file_ns: &str,
  preferred: Option<&Calcit>,
  fallback: Option<&Calcit>,
  ctx: &PreprocessContext,
) -> NodeLocation {
  let located = |node: &Calcit| node.get_location().or_else(|| crate::calcit::type_expr::first_location(node));
  preferred
    .and_then(located)
    .or_else(|| fallback.and_then(located))
    .or_else(|| ctx.call_location.clone())
    .or_else(|| {
      ctx
        .call_stack
        .as_list()
        .first()
        .map(|frame| NodeLocation::new(frame.ns.to_owned(), frame.def.to_owned(), Arc::new(vec![])))
    })
    .unwrap_or_else(|| {
      NodeLocation::new(
        Arc::from(file_ns),
        super::super::current_compiling_def_name(file_ns),
        Arc::new(vec![]),
      )
    })
}

fn is_quote_head(node: Option<&Calcit>) -> bool {
  match node {
    Some(Calcit::Syntax(CalcitSyntax::Quote, _)) => true,
    Some(Calcit::Symbol { sym, .. }) => sym.as_ref() == "quote",
    Some(Calcit::Import(CalcitImport { ns, def, .. })) => ns.as_ref() == calcit::CORE_NS && def.as_ref() == "quote",
    _ => false,
  }
}

fn is_enum_constructor_head(node: &Calcit) -> bool {
  match node {
    Calcit::Proc(CalcitProc::NativeEnum) => true,
    Calcit::Symbol { sym, .. } => sym.as_ref() == "::",
    Calcit::Import(CalcitImport { ns, def, .. }) => ns.as_ref() == calcit::CORE_NS && def.as_ref() == "::",
    _ => false,
  }
}

fn legacy_fn_constructor_label(node: &Calcit) -> Option<&'static str> {
  match node {
    Calcit::Tag(tag) if tag.ref_str() == "fn" => Some(":fn"),
    Calcit::Symbol { sym, .. } => match sym.as_ref() {
      "'Fn" => Some("'Fn"),
      ":fn" => Some(":fn"),
      _ => None,
    },
    Calcit::List(items) if items.len() == 2 && is_quote_head(items.first()) => match items.get(1) {
      Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "Fn" => Some("'Fn"),
      _ => None,
    },
    _ => None,
  }
}

fn find_legacy_fn_constructor_in_cirru(node: &Cirru, check_quoted_fn: bool) -> Option<&'static str> {
  let Cirru::List(items) = node else {
    return None;
  };
  if matches!(items.first(), Some(Cirru::Leaf(head)) if matches!(head.as_ref(), ":features" | ":kind" | ":open")) {
    return None;
  }
  if items.len() >= 2 && matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "::") {
    match items.get(1) {
      Some(Cirru::Leaf(s)) if s.as_ref() == ":fn" => return Some(":fn"),
      Some(Cirru::Leaf(s)) if check_quoted_fn && s.as_ref() == "'Fn" => return Some("'Fn"),
      Some(Cirru::List(quoted))
        if check_quoted_fn
          && quoted.len() == 2
          && matches!(quoted.first(), Some(Cirru::Leaf(q)) if q.as_ref() == "quote")
          && matches!(quoted.get(1), Some(Cirru::Leaf(f)) if f.as_ref() == "Fn") =>
      {
        return Some("'Fn");
      }
      _ => {}
    }
  }
  items
    .iter()
    .find_map(|item| find_legacy_fn_constructor_in_cirru(item, check_quoted_fn))
}

fn find_legacy_fn_constructor_in_calcit(form: &Calcit, check_quoted_fn: bool) -> Option<&'static str> {
  match form {
    Calcit::CirruQuote(node) => find_legacy_fn_constructor_in_cirru(node, check_quoted_fn),
    Calcit::Map(map) => map.iter().find_map(|(key, val)| {
      if matches!(key, Calcit::Tag(tag) if matches!(tag.ref_str(), "features" | "kind" | "open")) {
        None
      } else {
        find_legacy_fn_constructor_in_calcit(val, check_quoted_fn)
      }
    }),
    Calcit::Enum(enum_value) => {
      if enum_value.sum_type.is_none()
        && let Some(label) = legacy_fn_constructor_label(&enum_value.tag)
        && (label == ":fn" || check_quoted_fn)
      {
        Some(label)
      } else {
        enum_value
          .extra
          .iter()
          .find_map(|item| find_legacy_fn_constructor_in_calcit(item, check_quoted_fn))
      }
    }
    Calcit::List(items) => {
      let skip_clause = matches!(items.first(), Some(Calcit::Tag(tag)) if matches!(tag.ref_str(), "features" | "kind" | "open"))
        || matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if matches!(sym.as_ref(), ":features" | ":kind" | ":open"));
      if skip_clause {
        return None;
      }
      if items.len() >= 2
        && is_enum_constructor_head(&items[0])
        && let Some(label) = legacy_fn_constructor_label(&items[1])
        && (label == ":fn" || check_quoted_fn)
      {
        return Some(label);
      }
      let start = usize::from(items.len() >= 2 && matches!(items.first(), Some(Calcit::Tag(_))));
      items
        .iter()
        .skip(start)
        .find_map(|item| find_legacy_fn_constructor_in_calcit(item, check_quoted_fn))
    }
    _ => None,
  }
}

fn push_legacy_fn_syntax_advisory(position: &str, label: &str, location: NodeLocation) {
  let message = format!(
    "`{position}` uses legacy `(:: {label} ...)` function type syntax; write `(Fn ...)` instead, or run `calcit edit format` to migrate the Snapshot"
  );
  push_advisory(LocatedWarning::new_with_detail(
    message,
    location,
    Some(crate::snapshot::LEGACY_TYPE_SYNTAX_WARNING.to_owned()),
    None,
  ));
}

/// Emit a non-blocking `[W_LEGACY_SYNTAX]` advisory when `assert-type` or
/// `unsafe-coerce` receives legacy `(:: 'Fn ...)` / `(:: :fn ...)` syntax.
pub(super) fn warn_legacy_fn_type_form(
  form: &Calcit,
  position: &str,
  head_ns: &str,
  ctx: &PreprocessContext,
  fallback_loc: Option<&Calcit>,
) {
  if !should_emit_legacy_syntax_advisory(head_ns, ctx.file_ns) {
    return;
  }
  if let Some(label) = find_legacy_fn_constructor_in_calcit(form, true) {
    let location = resolve_advisory_location(ctx.file_ns, Some(form), fallback_loc, ctx);
    push_legacy_fn_syntax_advisory(position, label, location);
  }
}

/// Emit a non-blocking `[W_LEGACY_SYNTAX]` advisory when `fn-type` receives
/// legacy `(:: 'Fn ...)` / `(:: :fn ...)` syntax.
pub(super) fn warn_legacy_fn_hint_payload(form: &Calcit, position: &str, head_ns: &str, ctx: &PreprocessContext) {
  if !should_emit_legacy_syntax_advisory(head_ns, ctx.file_ns) {
    return;
  }
  let unwrapped = match form {
    Calcit::List(items) if items.len() == 2 && is_quote_head(items.first()) => items.get(1).unwrap_or(form),
    _ => form,
  };
  if let Calcit::List(items) = unwrapped
    && items.len() >= 2
    && is_enum_constructor_head(&items[0])
    && let Some(label) = legacy_fn_constructor_label(&items[1])
  {
    let location = resolve_advisory_location(ctx.file_ns, Some(form), None, ctx);
    push_legacy_fn_syntax_advisory(position, label, location);
    return;
  }
  // Nested `(:: 'Fn ...)` inside `{}` may originate from `code_to_calcit`
  // expanding canonical `fn-type $ Fn (Fn ...) (-> ...)`, so only flag `:fn`
  // inside an already-unwrapped schema map.
  if let Some(label) = find_legacy_fn_constructor_in_calcit(unwrapped, false) {
    let location = resolve_advisory_location(ctx.file_ns, Some(form), None, ctx);
    push_legacy_fn_syntax_advisory(position, label, location);
  }
}

pub(in super::super) fn reject_retired_any_type_form(
  form: &Calcit,
  position: &str,
  call_stack: &CallStackList,
  location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  fn has_retired_any(form: &Calcit) -> bool {
    match form {
      Calcit::Tag(tag) => tag.ref_str() == "any",
      Calcit::Symbol { sym, .. } => matches!(sym.as_ref(), ":any" | "'any"),
      Calcit::CirruQuote(node) => crate::snapshot::find_legacy_any_in_type(node).is_some(),
      Calcit::Map(map) => map.iter().any(|(key, val)| {
        if matches!(key, Calcit::Tag(tag) if tag.ref_str() == "features") {
          false
        } else {
          has_retired_any(val)
        }
      }),
      Calcit::Enum(enum_value) => enum_value.extra.iter().any(has_retired_any),
      Calcit::List(items) => {
        let skip_feature = matches!(items.first(), Some(Calcit::Tag(tag)) if tag.ref_str() == "features")
          || matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == ":features");
        if skip_feature {
          return false;
        }
        // In `{}` map literals, `(:key val)` pairs store keys at index 0.
        if items.len() >= 2 && matches!(items.first(), Some(Calcit::Tag(tag)) if tag.ref_str() != "any") {
          return items.iter().skip(1).any(has_retired_any);
        }
        items.iter().any(has_retired_any)
      }
      _ => false,
    }
  }
  if let Some(spelling) = find_retired_anonymous_enum_in_calcit(form) {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      crate::calcit::type_expr::removed_anonymous_enum_message(&spelling),
      crate::calcit::type_expr::REMOVED_ANONYMOUS_ENUM_ERROR,
      call_stack,
      location.or_else(|| form.get_location()),
    ));
  }
  if !has_retired_any(form) {
    return Ok(());
  }
  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!(
      "`{position}` uses retired `:any` type alias; write `Dynamic` only for genuinely open boundaries, or use a concrete type / `:generics` type variable",
    ),
    crate::snapshot::LEGACY_TYPE_SYNTAX_CODE,
    call_stack,
    location.or_else(|| form.get_location()),
  ))
}

pub(in super::super) fn reject_forbidden_nil_type_form(
  form: &Calcit,
  position: &str,
  file_ns: &str,
  call_stack: &CallStackList,
  location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  if is_core_or_replay_ns(file_ns) {
    return Ok(());
  }
  fn has_forbidden_nil_type(form: &Calcit) -> bool {
    match form {
      Calcit::Nil => true,
      Calcit::Tag(tag) => tag.ref_str() == "nil",
      Calcit::Symbol { sym, .. } => matches!(sym.as_ref(), "Nil" | ":nil" | "'Nil" | "'nil" | "nil"),
      Calcit::CirruQuote(node) => crate::snapshot::find_forbidden_nil_in_type(node).is_some(),
      Calcit::Map(map) => map.iter().any(|(key, val)| {
        if matches!(key, Calcit::Tag(tag) if matches!(tag.ref_str(), "features" | "open" | "kind" | "rest" | "guard" | "optional")) {
          false
        } else {
          has_forbidden_nil_type(val)
        }
      }),
      Calcit::Enum(enum_value) => enum_value.extra.iter().any(has_forbidden_nil_type),
      Calcit::List(items) => {
        let skip_clause = matches!(items.first(), Some(Calcit::Tag(tag)) if matches!(tag.ref_str(), "features" | "open"))
          || matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if matches!(sym.as_ref(), ":features" | ":open"));
        if skip_clause {
          return false;
        }
        if items.len() >= 2 && matches!(items.first(), Some(Calcit::Tag(tag)) if tag.ref_str() != "nil") {
          return items.iter().skip(1).any(has_forbidden_nil_type);
        }
        items.iter().any(has_forbidden_nil_type)
      }
      _ => false,
    }
  }
  if !has_forbidden_nil_type(form) {
    return Ok(());
  }
  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!(
      "`{position}` uses forbidden `Nil` / `:nil` type annotation (0.64.0); use `Option<T>` for absence, `Unit` for no return value, or `JsNullish<T>` at JS FFI boundaries",
    ),
    crate::snapshot::NIL_TYPE_FORBIDDEN_ERROR,
    call_stack,
    location.or_else(|| form.get_location()),
  ))
}

fn find_retired_anonymous_enum_in_calcit(form: &Calcit) -> Option<String> {
  match form {
    Calcit::Tag(tag) if matches!(tag.ref_str(), "enum" | "tuple") => Some(format!(":{}", tag.ref_str())),
    Calcit::Symbol { sym, .. } => {
      let bare = sym.trim_start_matches('\'');
      if matches!(bare, "AnyEnum" | "Enum" | ":enum" | ":tuple") {
        Some(bare.to_owned())
      } else {
        None
      }
    }
    Calcit::CirruQuote(node) => find_retired_anonymous_enum_in_cirru(node),
    Calcit::Map(map) => map.iter().find_map(|(key, val)| {
      if matches!(key, Calcit::Tag(tag) if matches!(tag.ref_str(), "features" | "kind" | "open")) {
        None
      } else {
        find_retired_anonymous_enum_in_calcit(val)
      }
    }),
    Calcit::Enum(enum_value) => {
      if enum_value.sum_type.is_none()
        && let Some(spelling) = find_retired_anonymous_enum_in_calcit(&enum_value.tag)
      {
        Some(spelling)
      } else {
        enum_value.extra.iter().find_map(find_retired_anonymous_enum_in_calcit)
      }
    }
    Calcit::List(items) => {
      let skip_clause = matches!(items.first(), Some(Calcit::Tag(tag)) if matches!(tag.ref_str(), "features" | "kind" | "open"))
        || matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if matches!(sym.as_ref(), ":features" | ":kind" | ":open"));
      if skip_clause {
        return None;
      }
      if items.len() >= 2 && matches!(items.first(), Some(Calcit::Tag(tag)) if !matches!(tag.ref_str(), "enum" | "tuple")) {
        return items.iter().skip(1).find_map(find_retired_anonymous_enum_in_calcit);
      }
      items.iter().find_map(find_retired_anonymous_enum_in_calcit)
    }
    _ => None,
  }
}

fn find_retired_anonymous_enum_in_cirru(node: &Cirru) -> Option<String> {
  match node {
    Cirru::Leaf(s) => {
      let bare = s.trim_start_matches('\'');
      if matches!(bare, "AnyEnum" | "Enum" | ":enum" | ":tuple") {
        Some(bare.to_owned())
      } else {
        None
      }
    }
    Cirru::List(items) => {
      if matches!(items.first(), Some(Cirru::Leaf(head)) if matches!(head.as_ref(), ":features" | ":kind" | ":open")) {
        return None;
      }
      items.iter().find_map(find_retired_anonymous_enum_in_cirru)
    }
  }
}

/// `defstruct` quotes each field type once more, so a compact field type reaches
/// `&struct-def:new` as `([] :field (quote (quote …)))`. Swap the inner form for
/// the canonical type code, still quoted, so every backend reads the same data.
pub(in super::super) fn desugar_struct_field_types(args: &CalcitList, ctx: &PreprocessContext) -> Result<CalcitList, CalcitErr> {
  let mut changed = false;
  let mut ys: Vec<Calcit> = Vec::with_capacity(args.len());
  for arg in args.iter() {
    // `([] :field (quote type) default?)`; a trailing default is kept as is.
    if let Calcit::List(entry) = arg
      && (entry.len() == 3 || entry.len() == 4)
      && let Some(Calcit::List(quoted)) = entry.get(2)
      && quoted.len() == 2
      && match quoted.first() {
        Some(Calcit::Syntax(CalcitSyntax::Quote, _)) => true,
        Some(Calcit::Symbol { sym, .. }) => sym.as_ref() == "quote",
        _ => false,
      }
      && let Some(inner) = quoted.get(1)
    {
      let field_form = if crate::calcit::type_expr::desugar_quoted_form(inner).is_some() {
        let canonical = desugar_compact_type_form(inner, ctx)?;
        let mut items: Vec<Calcit> = entry.iter().take(2).cloned().collect();
        items.push(Calcit::from(vec![quoted[0].to_owned(), canonical.clone()]));
        items.extend(entry.iter().skip(3).cloned());
        ys.push(Calcit::from(items));
        changed = true;
        canonical
      } else {
        ys.push(arg.to_owned());
        inner.to_owned()
      };
      let loc = inner.get_location().or_else(|| ctx.call_location.clone());
      reject_legacy_type_forms(&field_form, "defstruct field", ctx.file_ns, ctx.call_stack, loc.clone())?;
      let field_type = resolve_local_type_refs_for_body(
        CalcitTypeAnnotation::parse_type_annotation_form_with_generics(&field_form, &ctx.scope_types.generic_names()),
        ctx.scope_types,
      );
      object_safety::reject_non_object_safe_dyn_traits(
        ctx.file_ns,
        "defstruct field",
        &field_type,
        ctx.file_ns,
        Some(ctx.scope_types),
        ctx.call_stack,
        loc,
      )?;
    } else {
      ys.push(arg.to_owned());
    }
  }
  Ok(if changed {
    CalcitList::from(ys.as_slice())
  } else {
    args.to_owned()
  })
}

/// Expand a compact type expression, written bare as `List Number` or quoted
/// as `quote $ List Number`, into its canonical form so later passes and
/// backends only see one shape. Other forms are returned as-is.
pub(in crate::runner) fn desugar_compact_type_form(form: &Calcit, ctx: &PreprocessContext) -> Result<Calcit, CalcitErr> {
  match crate::calcit::type_expr::desugar_quoted_form(form).or_else(|| crate::calcit::type_expr::desugar_bare_form(form)) {
    None => Ok(form.to_owned()),
    Some(Ok(canonical)) => Ok(canonical),
    Some(Err(message)) => {
      let (code, formatted) = if message.contains(crate::calcit::type_expr::REMOVED_ANONYMOUS_ENUM_ERROR) {
        (crate::calcit::type_expr::REMOVED_ANONYMOUS_ENUM_ERROR, message)
      } else if message.contains(crate::calcit::type_expr::REMOVED_OPEN_CACHE_ERROR) {
        (crate::calcit::type_expr::REMOVED_OPEN_CACHE_ERROR, message)
      } else {
        ("E_SYNTAX", format!("invalid compact type expression: {message}"))
      };
      Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        formatted,
        code,
        ctx.call_stack,
        form.get_location().or_else(|| crate::calcit::type_expr::first_location(form)),
      ))
    }
  }
}

/// Qualify `alias/Def` and `:refer`-imported names anywhere in an `assert-type`
/// type form, so the short spellings written by `edit format` (#2682), such as
/// `List lib/Task` or a referred union `U`, name the same declaration as the
/// full path. Lexical type names and generics keep their local meaning.
pub(in super::super) fn qualify_assert_type_form(form: &Calcit, file_ns: &str, scope_types: &ScopeTypes) -> Calcit {
  match form {
    Calcit::Symbol { sym, info, location } => {
      let bare = sym.trim_start_matches('\'');
      if scope_types.type_reference(bare).is_some() || scope_types.generic_names().iter().any(|name| name.as_ref() == bare) {
        form.to_owned()
      } else if !bare.contains('/')
        && file_ns != calcit::CORE_NS
        && !CalcitTypeAnnotation::is_builtin_type_symbol_name(bare)
        && program::has_def_code(file_ns, bare)
      {
        // A same-namespace definition such as a union `V` would otherwise be
        // read as a type variable inside `List V`.
        let quote_prefix = if sym.starts_with('\'') { "'" } else { "" };
        Calcit::Symbol {
          sym: Arc::from(format!("{quote_prefix}{file_ns}/{bare}")),
          info: info.to_owned(),
          location: location.to_owned(),
        }
      } else {
        qualify_decoder_type_form(form, file_ns)
      }
    }
    // The head names a type constructor such as `List` or `Fn`, never a
    // user definition, so only the arguments are qualified.
    Calcit::List(items) => Calcit::from(
      items
        .iter()
        .enumerate()
        .map(|(idx, item)| {
          if idx == 0 && matches!(item, Calcit::Symbol { .. }) {
            item.to_owned()
          } else {
            qualify_assert_type_form(item, file_ns, scope_types)
          }
        })
        .collect::<Vec<_>>(),
    ),
    _ => form.to_owned(),
  }
}
