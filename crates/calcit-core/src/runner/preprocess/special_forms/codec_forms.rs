use super::super::*;
use super::type_syntax::{desugar_compact_type_form, reject_legacy_type_forms};

/// Desugar a decode or cast target type, reporting a retired `::` / tag
/// spelling as the `W_LEGACY_SYNTAX` advisory with its compact form.
/// A tag target such as `:number` carries no location, so the value argument,
/// the call, or else the enclosing definition locates the advisory then.
pub(in crate::runner) fn desugar_decoder_type_form(
  head: &str,
  args: &CalcitList,
  ctx: &PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  let located = |node: &Calcit| node.get_location().or_else(|| crate::calcit::type_expr::first_location(node));
  let form = args.get(1).expect("validated decoder type argument");
  reject_legacy_type_forms(
    form,
    head,
    ctx.file_ns,
    ctx.call_stack,
    located(form).or_else(|| ctx.call_location.clone()),
  )?;
  if should_emit_project_source_lint(ctx.file_ns)
    && let Some(written) = decoder_type_form_to_cirru(form)
    && let Some(compact) = crate::snapshot::migrate_decoder_type_argument(&written)
    && let Some(location) = located(form)
      .or_else(|| args.first().and_then(located))
      .or_else(|| ctx.call_location.clone())
      .or_else(|| {
        ctx
          .call_stack
          .as_list()
          .first()
          .map(|frame| NodeLocation::new(frame.ns.to_owned(), frame.def.to_owned(), Arc::new(vec![])))
      })
  {
    let message = format!(
      "[Error] the `{head}` target type `{}` uses the retired `::`/tag type syntax; write `{}` instead, or run `calcit edit format` to migrate the Snapshot",
      crate::snapshot::render_cirru_inline(&written),
      crate::snapshot::render_cirru_inline(&compact)
    );
    push_advisory(LocatedWarning::new_with_detail(
      message,
      location,
      Some(crate::snapshot::LEGACY_TYPE_SYNTAX_CODE.to_owned()),
      None,
    ));
  }
  desugar_compact_type_form(form, ctx)
}

/// Source spelling of an unprocessed type form: `(quote X)` from a `'X` leaf
/// is printed back as `'X`.
pub(in super::super) fn decoder_type_form_to_cirru(form: &Calcit) -> Option<cirru_parser::Cirru> {
  match form {
    Calcit::List(items) => {
      if items.len() == 2
        && matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
        && let Some(Calcit::Symbol { sym, .. }) = items.get(1)
      {
        return Some(cirru_parser::Cirru::Leaf(format!("'{sym}").into()));
      }
      let mut nodes = Vec::with_capacity(items.len());
      for item in items.iter() {
        nodes.push(decoder_type_form_to_cirru(item)?);
      }
      Some(cirru_parser::Cirru::List(nodes))
    }
    _ => crate::data::cirru::calcit_to_cirru(form).ok(),
  }
}

/// Qualify namespace-aliased type names (`alias/Def`) inside a decoder type form
/// through the namespace's `:as` imports. The data shape, the static result type
/// and backend codegen all read this form, so an alias, a `:refer` name and a full
/// path must reach the same nominal declaration. Unknown prefixes are kept so the
/// decoder derivation reports them instead of widening to Dynamic.
pub(in super::super) fn qualify_decoder_type_form(form: &Calcit, file_ns: &str) -> Calcit {
  match form {
    Calcit::Symbol { sym, info, location } => {
      let quote_prefix = if sym.starts_with('\'') { "'" } else { "" };
      let bare = sym.trim_start_matches('\'');
      match bare.rsplit_once('/') {
        Some((prefix, _)) if program::lookup_ns_target_in_import(file_ns, prefix).is_none() => return form.to_owned(),
        Some(_) => {}
        // A `:refer`-imported or same-namespace definition has the identity of
        // its declaration, like the schema that names it (#2577). Type slots
        // (`*slot`) and built-in type names such as `String` keep their own meaning.
        None
          if bare.starts_with('*')
            || CalcitTypeAnnotation::is_builtin_type_symbol_name(bare)
            || CalcitTypeAnnotation::canonical_type_symbol_name(bare) == Some("Tuple")
            || (file_ns == calcit::CORE_NS && program::has_def_code(file_ns, bare))
            || (!program::has_def_code(file_ns, bare) && program::lookup_def_target_in_import(file_ns, bare).is_none()) =>
        {
          return form.to_owned();
        }
        None => {}
      }
      match program::resolve_type_name_in_ns(file_ns, bare) {
        Some((ns, def)) => Calcit::Symbol {
          sym: Arc::from(format!("{quote_prefix}{ns}/{def}")),
          info: info.to_owned(),
          location: location.to_owned(),
        },
        None => form.to_owned(),
      }
    }
    Calcit::List(items) => Calcit::from(
      items
        .iter()
        .map(|item| qualify_decoder_type_form(item, file_ns))
        .collect::<Vec<_>>(),
    ),
    _ => form.to_owned(),
  }
}

/// Generated lowerings (for example typed `first` / `nth`) re-preprocess their
/// already lowered receiver, so a decoder form may arrive with its derived
/// decoder handle attached. Keep that handle instead of rejecting the arity (#1745).
pub(in super::super) fn preprocess_lowered_decoder_form(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Option<Calcit>, CalcitErr> {
  if args.len() != 3 {
    return Ok(None);
  }
  let (Some(value), Some(type_form), Some(handle)) = (args.first(), args.get(1), args.get(2)) else {
    return Ok(None);
  };
  if crate::calcit::data_shape::DataShapeGraph::from_calcit_handle(handle).is_none() {
    return Ok(None);
  }
  let value_form = preprocess_expr(
    value,
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;
  Ok(Some(Calcit::from(vec![
    Calcit::Syntax(head.to_owned(), Arc::from(head_ns)),
    value_form,
    type_form.to_owned(),
    handle.to_owned(),
  ])))
}

fn prepare_data_shape_target(
  head: &CalcitSyntax,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<(Calcit, Calcit, Arc<CalcitTypeAnnotation>), CalcitErr> {
  let source_type_form = desugar_decoder_type_form(head.as_ref(), args, ctx)?;
  let type_form = qualify_decoder_type_form(&source_type_form, ctx.file_ns);
  let target = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(&type_form, &[]);
  ensure_annotation_slot_representatives(ctx.file_ns, &target, ctx.check_warnings, ctx.call_stack)?;
  Ok((source_type_form, type_form, target))
}

fn codec_derive_error(
  head: &CalcitSyntax,
  action: &str,
  error: crate::calcit::data_shape::DataShapeError,
  call_stack: &CallStackList,
  location: Option<NodeLocation>,
) -> CalcitErr {
  let mut err = CalcitErr::use_msg_stack_location(CalcitErrKind::Type, format!("{head} {action}: {error}"), call_stack, location)
    .with_code("E_CODEC_DERIVE");
  if let Some(hint) = error.hint() {
    err.hint = Some(hint.into());
  }
  err
}

fn decoder_derive_location(source_type_form: &Calcit, args: &CalcitList, ctx: &PreprocessContext) -> Option<NodeLocation> {
  source_type_form
    .get_location()
    .or_else(|| crate::calcit::type_expr::first_location(source_type_form))
    .or_else(|| ctx.call_location.clone())
    .or_else(|| args.first().and_then(Calcit::get_location))
}

pub fn preprocess_parse_cirru_edn_as(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  if let Some(lowered) = preprocess_lowered_decoder_form(head, head_ns, args, ctx)? {
    return Ok(lowered);
  }
  if args.len() != 2 {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Arity,
        format!("{head} expected a string and a type expression, got {}", args.len()),
        ctx.call_stack,
        args.first().and_then(Calcit::get_location),
      )
      .with_code("E_ARITY"),
    );
  }

  let text_form = preprocess_expr(
    args.first().expect("validated parse-cirru-edn-as text"),
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;
  if let Some(actual) = resolve_type_value(&text_form, ctx.scope_types)
    && !matches!(actual.as_ref(), CalcitTypeAnnotation::String | CalcitTypeAnnotation::Dynamic)
  {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!("{head} expected String input, got {}", actual.to_brief_string()),
      "E_CODEC_DERIVE",
      ctx.call_stack,
      text_form.get_location(),
    ));
  }
  let (source_type_form, type_form, target) = prepare_data_shape_target(head, args, ctx)?;
  let decoder = crate::calcit::data_shape::DataShapeGraph::build_for_edn_decode(target.as_ref(), ctx.file_ns).map_err(|error| {
    codec_derive_error(
      head,
      "cannot derive a decoder",
      error,
      ctx.call_stack,
      decoder_derive_location(&source_type_form, args, ctx),
    )
  })?;

  Ok(Calcit::from(vec![
    Calcit::Syntax(head.to_owned(), Arc::from(head_ns)),
    text_form,
    type_form,
    decoder.into_calcit_handle(),
  ]))
}

pub fn preprocess_decode_map_as(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  if let Some(lowered) = preprocess_lowered_decoder_form(head, head_ns, args, ctx)? {
    return Ok(lowered);
  }
  if args.len() != 2 {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Arity,
        format!("{head} expected a value and a type expression, got {}", args.len()),
        ctx.call_stack,
        args.first().and_then(Calcit::get_location),
      )
      .with_code("E_ARITY"),
    );
  }
  let value_form = preprocess_expr(
    args.first().expect("validated decode-map-as value"),
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;
  if let Some(actual) = resolve_type_value(&value_form, ctx.scope_types)
    && actual.as_ref().resolve_to_struct().is_some()
  {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "{head} expects an undecoded Map/host value, but received the already nominal Struct `{}`. Use the typed Struct directly; decode only at the external data boundary before storing or dispatching it",
        actual.to_brief_string()
      ),
      "E_CODEC_DERIVE",
      ctx.call_stack,
      value_form.get_location(),
    ));
  }
  let (source_type_form, type_form, target) = prepare_data_shape_target(head, args, ctx)?;
  let decoder = crate::calcit::data_shape::DataShapeGraph::build_open(target.as_ref(), ctx.file_ns).map_err(|error| {
    codec_derive_error(
      head,
      "cannot derive a runtime map decoder",
      error,
      ctx.call_stack,
      decoder_derive_location(&source_type_form, args, ctx),
    )
  })?;
  Ok(Calcit::from(vec![
    Calcit::Syntax(head.to_owned(), Arc::from(head_ns)),
    value_form,
    type_form,
    decoder.into_calcit_handle(),
  ]))
}

/// `encode-map-as value Type` (#2562): the value must already have the
/// declared type; the result is the open shape `decode-map-as` reads back.
pub fn preprocess_encode_map_as(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  if let Some(lowered) = preprocess_lowered_decoder_form(head, head_ns, args, ctx)? {
    return Ok(lowered);
  }
  if args.len() != 2 {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Arity,
        format!("{head} expected a value and a type expression, got {}", args.len()),
        ctx.call_stack,
        args.first().and_then(Calcit::get_location),
      )
      .with_code("E_ARITY"),
    );
  }
  let value_form = preprocess_expr(
    args.first().expect("validated encode-map-as value"),
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;
  let (source_type_form, type_form, target) = prepare_data_shape_target(head, args, ctx)?;
  if type_checking::expression_has_known_mismatch(&value_form, &target, ctx.scope_types) {
    let actual = resolve_type_value(&value_form, ctx.scope_types)
      .map(|actual| actual.to_brief_string())
      .unwrap_or_else(|| "unknown".to_owned());
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "{head} encodes a value of the declared type, but the value has type `{actual}` and the target is `{}`",
        target.to_brief_string()
      ),
      "E_CODEC_DERIVE",
      ctx.call_stack,
      value_form.get_location().or_else(|| source_type_form.get_location()),
    ));
  }
  let encoder = crate::calcit::data_shape::DataShapeGraph::build_for_encode(target.as_ref(), ctx.file_ns).map_err(|error| {
    codec_derive_error(
      head,
      "cannot derive a runtime map encoder",
      error,
      ctx.call_stack,
      source_type_form.get_location(),
    )
  })?;
  Ok(Calcit::from(vec![
    Calcit::Syntax(head.to_owned(), Arc::from(head_ns)),
    value_form,
    type_form,
    encoder.into_calcit_handle(),
  ]))
}

pub fn preprocess_try_parse_json_as(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  if let Some(lowered) = preprocess_lowered_decoder_form(head, head_ns, args, ctx)? {
    return Ok(lowered);
  }
  if args.len() != 2 {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Arity,
        format!("{head} expected a string and a type expression, got {}", args.len()),
        ctx.call_stack,
        args.first().and_then(Calcit::get_location),
      )
      .with_code("E_ARITY"),
    );
  }

  let text_form = preprocess_expr(
    args.first().expect("validated try-parse-json-as text"),
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;
  if let Some(actual) = resolve_type_value(&text_form, ctx.scope_types)
    && !matches!(actual.as_ref(), CalcitTypeAnnotation::String | CalcitTypeAnnotation::Dynamic)
  {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!("{head} expected String input, got {}", actual.to_brief_string()),
      "E_CODEC_DERIVE",
      ctx.call_stack,
      text_form.get_location(),
    ));
  }
  let (source_type_form, type_form, target) = prepare_data_shape_target(head, args, ctx)?;
  let decoder = crate::calcit::data_shape::DataShapeGraph::build_for_json(target.as_ref(), ctx.file_ns).map_err(|error| {
    codec_derive_error(
      head,
      "cannot derive a JSON decoder",
      error,
      ctx.call_stack,
      decoder_derive_location(&source_type_form, args, ctx),
    )
  })?;

  Ok(Calcit::from(vec![
    Calcit::Syntax(head.to_owned(), Arc::from(head_ns)),
    text_form,
    type_form,
    decoder.into_calcit_handle(),
  ]))
}

pub fn preprocess_format_cirru_edn_as(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  if let Some(lowered) = preprocess_lowered_decoder_form(head, head_ns, args, ctx)? {
    return Ok(lowered);
  }
  if args.len() != 2 {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Arity,
        format!("{head} expected a value and a type expression, got {}", args.len()),
        ctx.call_stack,
        args.first().and_then(Calcit::get_location),
      )
      .with_code("E_ARITY"),
    );
  }

  let value_form = preprocess_expr(
    args.first().expect("validated format-cirru-edn-as value"),
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;
  let (source_type_form, type_form, target) = prepare_data_shape_target(head, args, ctx)?;
  if type_checking::expression_has_known_mismatch(&value_form, &target, ctx.scope_types) {
    let actual = resolve_type_value(&value_form, ctx.scope_types)
      .map(|actual| actual.to_brief_string())
      .unwrap_or_else(|| "unknown".to_owned());
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "{head} formats a value of the declared type, but the value has type `{actual}` and the target is `{}`",
        target.to_brief_string()
      ),
      "E_CODEC_DERIVE",
      ctx.call_stack,
      value_form.get_location().or_else(|| source_type_form.get_location()),
    ));
  }
  let encoder = crate::calcit::data_shape::DataShapeGraph::build_for_edn_encode(target.as_ref(), ctx.file_ns).map_err(|error| {
    codec_derive_error(
      head,
      "cannot derive a Cirru EDN encoder",
      error,
      ctx.call_stack,
      decoder_derive_location(&source_type_form, args, ctx),
    )
  })?;

  Ok(Calcit::from(vec![
    Calcit::Syntax(head.to_owned(), Arc::from(head_ns)),
    value_form,
    type_form,
    encoder.into_calcit_handle(),
  ]))
}

pub fn preprocess_format_json_as(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  if let Some(lowered) = preprocess_lowered_decoder_form(head, head_ns, args, ctx)? {
    return Ok(lowered);
  }
  if args.len() != 2 {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Arity,
        format!("{head} expected a value and a type expression, got {}", args.len()),
        ctx.call_stack,
        args.first().and_then(Calcit::get_location),
      )
      .with_code("E_ARITY"),
    );
  }

  let value_form = preprocess_expr(
    args.first().expect("validated format-json-as value"),
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;
  let (source_type_form, type_form, target) = prepare_data_shape_target(head, args, ctx)?;
  if type_checking::expression_has_known_mismatch(&value_form, &target, ctx.scope_types) {
    let actual = resolve_type_value(&value_form, ctx.scope_types)
      .map(|actual| actual.to_brief_string())
      .unwrap_or_else(|| "unknown".to_owned());
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "{head} formats a value of the declared type, but the value has type `{actual}` and the target is `{}`",
        target.to_brief_string()
      ),
      "E_CODEC_DERIVE",
      ctx.call_stack,
      value_form.get_location().or_else(|| source_type_form.get_location()),
    ));
  }
  let encoder = crate::calcit::data_shape::DataShapeGraph::build_for_json(target.as_ref(), ctx.file_ns).map_err(|error| {
    codec_derive_error(
      head,
      "cannot derive a JSON encoder",
      error,
      ctx.call_stack,
      decoder_derive_location(&source_type_form, args, ctx),
    )
  })?;

  Ok(Calcit::from(vec![
    Calcit::Syntax(head.to_owned(), Arc::from(head_ns)),
    value_form,
    type_form,
    encoder.into_calcit_handle(),
  ]))
}
