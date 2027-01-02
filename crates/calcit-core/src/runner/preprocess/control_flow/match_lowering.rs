//! Desugaring passes for literal `match` forms.

use super::*;

/// A `match` branch pattern that compares by value instead of destructuring an enum.
fn is_match_literal_pattern(pattern: &Calcit) -> bool {
  matches!(
    pattern,
    Calcit::Tag(_) | Calcit::Str(_) | Calcit::Number(_) | Calcit::Bool(_) | Calcit::Nil
  )
}

/// Short type name used in literal `match` diagnostics.
fn match_literal_kind(pattern: &Calcit) -> &'static str {
  match pattern {
    Calcit::Tag(_) => "tag",
    Calcit::Str(_) => "string",
    Calcit::Number(_) => "number",
    Calcit::Bool(_) => "bool",
    _ => "nil",
  }
}

/// Lower `match` over literal patterns (`:tag`, `|str`, `1`, `true`, `nil`, plus an optional trailing `_` or catch-all variable)
/// into `&let` + an `if` chain, so every backend shares the existing value-equality semantics.
/// Returns `None` when the form uses enum patterns, which stay on the enum path.
pub(super) fn try_lower_literal_match(
  args: &CalcitList,
  ctx: &mut PreprocessContext,
  phase: &mut MacroSourcePhase,
) -> Result<Option<Calcit>, CalcitErr> {
  let checking = matches!(phase, MacroSourcePhase::Check);
  let mut pairs: Vec<(&Calcit, &Calcit)> = vec![];
  let mut has_literal = false;
  for branch in args.iter().skip(1) {
    let Calcit::List(pair) = branch else {
      return Ok(None);
    };
    if pair.len() != 2 {
      return Ok(None);
    }
    has_literal |= is_match_literal_pattern(&pair[0]);
    pairs.push((&pair[0], &pair[1]));
  }
  if !has_literal {
    return Ok(None);
  }

  let mut literals: Vec<(&Calcit, &Calcit)> = vec![];
  let mut default_branch: Option<(Option<&Calcit>, &Calcit)> = None;
  for (idx, (pattern, body)) in pairs.iter().enumerate() {
    match pattern {
      Calcit::Symbol { sym, .. } => {
        if idx + 1 != pairs.len() {
          let message = if sym.as_ref() == "_" {
            "match wildcard `_` must be the last branch of a literal match".to_owned()
          } else {
            format!("match catch-all variable `{sym}` must be the last branch of a literal match")
          };
          return Err(
            CalcitErr::use_msg_stack_location(CalcitErrKind::Syntax, message, ctx.call_stack, pattern.get_location())
              .with_code("E_MATCH_SHAPE"),
          );
        }
        let binding = (sym.as_ref() != "_").then_some(*pattern);
        default_branch = Some((binding, *body));
      }
      p if is_match_literal_pattern(p) => {
        if checking && let Some((previous, _)) = literals.iter().find(|(seen, _)| *seen == *pattern) {
          gen_check_warning_code(
            format!(
              "[Error] match: duplicated literal pattern `{previous}`, later branch is unreachable, at {}/{}",
              ctx.file_ns,
              ctx.call_stack.as_list().first().map(|f| f.def.as_ref()).unwrap_or("?")
            ),
            "E_MATCH_SHAPE",
            ctx.file_ns,
            ctx.check_warnings,
          );
        }
        literals.push((pattern, body));
      }
      other => {
        return Err(
          CalcitErr::use_msg_stack_location(
            CalcitErrKind::Syntax,
            format!("match mixes literal patterns with enum pattern, got: {other}"),
            ctx.call_stack,
            other.get_location(),
          )
          .with_code("E_MATCH_SHAPE"),
        );
      }
    }
  }

  let file_ns = ctx.file_ns;
  let value_sym = generated_path_symbol("match_v", file_ns, ctx.call_stack)?;
  let scrutinee_is_proven_bool = matches!(&args[0], Calcit::Bool(_))
    || resolve_type_value(&args[0], ctx.scope_types).is_some_and(|ty| {
      matches!(
        CalcitTypeAnnotation::expand_value_type_aliases(&ty).as_ref(),
        CalcitTypeAnnotation::Bool
      )
    });
  let is_exhaustive_bool = scrutinee_is_proven_bool
    && default_branch.is_none()
    && literals.iter().all(|(p, _)| matches!(p, Calcit::Bool(_)))
    && literals.iter().any(|(p, _)| matches!(p, Calcit::Bool(true)))
    && literals.iter().any(|(p, _)| matches!(p, Calcit::Bool(false)));

  let chain = if is_exhaustive_bool {
    let (first_pat, first_body) = literals[0];
    let Calcit::Bool(first_bool) = *first_pat else {
      unreachable!("checked by is_exhaustive_bool");
    };
    let (_, opposite_body) = literals
      .iter()
      .find(|(p, _)| matches!(p, Calcit::Bool(b) if *b != first_bool))
      .expect("checked by is_exhaustive_bool");
    generated_if(
      generated_call(vec![
        Calcit::Proc(CalcitProc::NativeEquals),
        value_sym.to_owned(),
        Calcit::Bool(first_bool),
      ]),
      first_body.to_owned(),
      (*opposite_body).to_owned(),
      file_ns,
    )
  } else {
    let mut chain = match default_branch {
      Some((None, body)) => body.to_owned(),
      Some((Some(var_sym), body)) => generated_let(var_sym.to_owned(), value_sym.to_owned(), body.to_owned(), file_ns),
      None => generated_call(vec![
        Calcit::Proc(CalcitProc::Raise),
        generated_core_call(
          "str-spaced",
          vec![
            Calcit::Str(Arc::from("match: no matching branch for literal value:")),
            value_sym.to_owned(),
          ],
          file_ns,
        ),
      ]),
    };
    for (pattern, body) in literals.iter().rev() {
      chain = generated_if(
        generated_call(vec![
          Calcit::Proc(CalcitProc::NativeEquals),
          value_sym.to_owned(),
          (*pattern).to_owned(),
        ]),
        (*body).to_owned(),
        chain,
        file_ns,
      );
    }
    chain
  };
  let lowered = generated_let(value_sym, args[0].to_owned(), chain, file_ns);
  // `phase.process()` forwards the current expected-type offer to the lowered form in Check mode.
  let processed = phase.process(
    &lowered,
    PreprocessContext::new(ctx.scope_defs, ctx.scope_types, file_ns, ctx.check_warnings, ctx.call_stack),
  )?;

  if checking && post_lowering::enabled() {
    let before_type = infer_type_from_expr(&processed, ctx.scope_types).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone());
    post_lowering::record_rewrite_with_expected_type(
      post_lowering::RewriteOrigin::MatchLowering,
      || {
        let mut form = Vec::with_capacity(args.len() + 1);
        form.push(Calcit::Syntax(CalcitSyntax::Match, Arc::from(file_ns)));
        form.extend(args.iter().cloned());
        Calcit::from(CalcitList::Vector(form))
      },
      before_type,
      &processed,
      ctx.scope_types,
      ctx.call_location.clone(),
    );
  }

  // The matched value is the second element of the processed `&let` binding pair.
  if checking
    && let Calcit::List(items) = &processed
    && let Some(Calcit::List(binding)) = items.get(1)
    && let Some(value_form) = binding.get(1)
    && let Some(value_type) = infer_type_from_expr(value_form, ctx.scope_types)
  {
    for (pattern, _) in literals.iter() {
      let mismatch = match (value_type.as_ref(), pattern) {
        (CalcitTypeAnnotation::Tag, p) => !matches!(p, Calcit::Tag(_) | Calcit::Nil),
        (CalcitTypeAnnotation::String, p) => !matches!(p, Calcit::Str(_) | Calcit::Nil),
        (CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_), p) => !matches!(p, Calcit::Number(_) | Calcit::Nil),
        (CalcitTypeAnnotation::Bool, p) => !matches!(p, Calcit::Bool(_) | Calcit::Nil),
        (t, _) if t.resolve_to_enum().is_some() => true,
        _ => false,
      };
      if mismatch {
        let hint = if value_type.resolve_to_enum().is_some() && matches!(pattern, Calcit::Tag(_)) {
          format!("; matching enum variants needs `({pattern})` instead of `{pattern}`")
        } else {
          String::new()
        };
        gen_check_warning_code(
          format!(
            "[Error] match: {} pattern `{pattern}` can never equal a value of type {}{hint}, at {}/{}",
            match_literal_kind(pattern),
            value_type.to_brief_string(),
            file_ns,
            ctx.call_stack.as_list().first().map(|f| f.def.as_ref()).unwrap_or("?")
          ),
          "E_MATCH_SHAPE",
          file_ns,
          ctx.check_warnings,
        );
      }
    }
  }
  Ok(Some(processed))
}
