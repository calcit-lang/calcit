//! Desugaring passes for literal `match` and `match (data-view x)` forms.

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

/// Lower `match` over literal patterns (`:tag`, `|str`, `1`, `true`, `nil`, plus an optional trailing `_`)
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
  let mut default_body: Option<&Calcit> = None;
  for (idx, (pattern, body)) in pairs.iter().enumerate() {
    match pattern {
      Calcit::Symbol { sym, .. } if sym.as_ref() == "_" => {
        if idx + 1 != pairs.len() {
          return Err(
            CalcitErr::use_msg_stack_location(
              CalcitErrKind::Syntax,
              "match wildcard `_` must be the last branch of a literal match".to_owned(),
              ctx.call_stack,
              pattern.get_location(),
            )
            .with_code("E_MATCH_SHAPE"),
          );
        }
        default_body = Some(body);
      }
      p if is_match_literal_pattern(p) => {
        if checking && let Some((previous, _)) = literals.iter().find(|(seen, _)| *seen == *pattern) {
          gen_check_warning_code(
            format!(
              "[Error] match: duplicated literal pattern `{previous}`, later branch is unreachable, at {}/{}",
              ctx.file_ns,
              ctx.call_stack.0.first().map(|f| f.def.as_ref()).unwrap_or("?")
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
  let mut chain = match default_body {
    Some(body) => body.to_owned(),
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
  let lowered = generated_let(value_sym, args[0].to_owned(), chain, file_ns);
  // `phase.process()` forwards the current expected-type offer to the lowered form in Check mode.
  let processed = phase.process(
    &lowered,
    PreprocessContext::new(ctx.scope_defs, ctx.scope_types, file_ns, ctx.check_warnings, ctx.call_stack),
  )?;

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
            ctx.call_stack.0.first().map(|f| f.def.as_ref()).unwrap_or("?")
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

/// Variants of core `Data` that `data-view` classifies with a type predicate, in declaration order.
/// `:other` is the complement of all of them and has no predicate.
const DATA_VIEW_VARIANTS: [&str; 13] = [
  "nil", "bool", "number", "string", "tag", "symbol", "list", "map", "set", "fn", "enum", "struct", "ref",
];

/// Payload type of a `Data` variant, mirroring the `defenum Data` declaration in core. Binding the
/// lowered alias with this type keeps the evidence identical to the enum path: collection elements
/// stay Dynamic even when the matched expression has a more precise static type.
fn data_view_payload_type(tag: &str) -> Arc<CalcitTypeAnnotation> {
  let open = || crate::calcit::DYNAMIC_TYPE.clone();
  Arc::new(match tag {
    "bool" => CalcitTypeAnnotation::Bool,
    "number" => CalcitTypeAnnotation::Number,
    "string" => CalcitTypeAnnotation::String,
    "tag" => CalcitTypeAnnotation::Tag,
    "symbol" => CalcitTypeAnnotation::Symbol,
    "list" => CalcitTypeAnnotation::List(open()),
    "map" => CalcitTypeAnnotation::Map(open(), open()),
    "set" => CalcitTypeAnnotation::Set(open()),
    _ => return open(),
  })
}

/// Head of the predicate that classifies one `Data` variant: a builtin proc where core has one.
fn data_view_predicate(tag: &str, file_ns: &str) -> Option<Calcit> {
  if tag == "nil" {
    return Some(Calcit::Proc(CalcitProc::NilQuestion));
  }
  let (name, _) = bundled_predicate_guards()
    .iter()
    .find(|(_, guard)| matches!(guard.to_calcit(), Calcit::Tag(kind) if kind.ref_str() == tag))?;
  Some(name.parse::<CalcitProc>().map_or_else(|_| core_import(name, file_ns), Calcit::Proc))
}

/// Lower `match (data-view x)` into a chain of type predicates on `x`, so no `Data` value is built
/// and only the predicates for variants that have a branch run. Each payload binding aliases the
/// matched value, which the predicate narrows inside its branch.
/// Returns `None` for any shape the enum path should report on or handle itself: a shadowed
/// `data-view`, malformed or duplicated branches, unknown variants, wrong arity, or an `:other`
/// branch that is not preceded by a branch for every other variant (its complement would need
/// explicit tests, and the enum path already reports the missing variants).
pub(super) fn try_lower_data_view_match(
  args: &CalcitList,
  ctx: &mut PreprocessContext,
  phase: &mut MacroSourcePhase,
) -> Result<Option<Calcit>, CalcitErr> {
  let checking = matches!(phase, MacroSourcePhase::Check);
  let Some(Calcit::List(call)) = args.first() else {
    return Ok(None);
  };
  if call.len() != 2 || !matches!(&call[0], Calcit::Symbol { sym, .. } if sym.as_ref() == "data-view") {
    return Ok(None);
  }
  let head_warnings = RefCell::new(vec![]);
  let head = preprocess_expr(
    &call[0],
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    if checking { ctx.check_warnings } else { &head_warnings },
    ctx.call_stack,
  )?;
  if !matches!(&head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == calcit::CORE_NS && &**def == "data-view")
    || !program::has_bundled_core_source()
  {
    return Ok(None);
  }

  // (variant tag, typed payload binding, body); the binding is None for `_` or a zero-payload variant.
  let mut arms: Vec<(&str, Option<Calcit>, &Calcit)> = vec![];
  let mut wildcard: Option<&Calcit> = None;
  for (idx, branch) in args.iter().enumerate().skip(1) {
    let Calcit::List(pair) = branch else {
      return Ok(None);
    };
    if pair.len() != 2 || wildcard.is_some() {
      return Ok(None);
    }
    match &pair[0] {
      Calcit::Symbol { sym, .. } if sym.as_ref() == "_" => {
        if idx + 1 != args.len() {
          return Ok(None);
        }
        wildcard = Some(&pair[1]);
      }
      Calcit::List(pattern) => {
        let Some(Calcit::Tag(tag)) = pattern.first() else {
          return Ok(None);
        };
        let tag = tag.ref_str();
        let arity = if tag == "other" || DATA_VIEW_VARIANTS.contains(&tag) {
          usize::from(tag != "nil")
        } else {
          return Ok(None);
        };
        if pattern.len() != arity + 1 || arms.iter().any(|(seen, _, _)| *seen == tag) {
          return Ok(None);
        }
        let binding = match pattern.get(1) {
          Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "_" => None,
          Some(Calcit::Symbol { sym, info, location }) => Some(Calcit::Local(CalcitLocal {
            idx: CalcitLocal::track_sym(sym),
            sym: sym.to_owned(),
            info: Arc::new(CalcitSymbolInfo {
              at_ns: info.at_ns.to_owned(),
              at_def: info.at_def.to_owned(),
            }),
            location: location.to_owned(),
            type_info: data_view_payload_type(tag),
          })),
          Some(_) => return Ok(None),
          None => None,
        };
        arms.push((tag, binding, &pair[1]));
      }
      _ => return Ok(None),
    }
  }
  let has_other = arms.iter().any(|(tag, _, _)| *tag == "other");
  let names_every_variant = DATA_VIEW_VARIANTS.iter().all(|name| arms.iter().any(|(tag, _, _)| tag == name));
  if arms.is_empty() || (has_other && (wildcard.is_some() || !names_every_variant)) {
    return Ok(None);
  }

  let file_ns = ctx.file_ns;
  let value_sym = generated_path_symbol("match_v", file_ns, ctx.call_stack)?;
  if let Calcit::Symbol { sym, .. } = &value_sym {
    DATA_VIEW_GUARD_LOCALS.with(|locals| locals.borrow_mut().insert(sym.clone()));
  }
  let bind_payload = |binding: &Option<Calcit>, body: &Calcit| match binding {
    Some(local) => generated_let(local.to_owned(), value_sym.to_owned(), body.to_owned(), file_ns),
    None => body.to_owned(),
  };

  let other_arm = arms.iter().find(|(tag, _, _)| *tag == "other");
  let mut chain = match (other_arm, wildcard) {
    (Some((_, binding, body)), _) => bind_payload(binding, body),
    (None, Some(body)) => body.to_owned(),
    (None, None) => {
      if checking {
        // Alphabetical, like the enum path's exhaustiveness report.
        let missing: BTreeSet<&str> = DATA_VIEW_VARIANTS
          .iter()
          .copied()
          .chain(["other"])
          .filter(|name| !arms.iter().any(|(tag, _, _)| tag == name))
          .collect();
        let missing: Vec<String> = missing.into_iter().map(|name| format!(":{name}")).collect();
        gen_check_warning_code(
          format!(
            "[Error] match on `Data` is not exhaustive. Missing variant(s): [{}], at {}/{}",
            missing.join(", "),
            file_ns,
            ctx.call_stack.0.first().map(|f| f.def.as_ref()).unwrap_or("?")
          ),
          "E_MATCH_NOT_EXHAUSTIVE",
          file_ns,
          ctx.check_warnings,
        );
      }
      generated_call(vec![
        Calcit::Proc(CalcitProc::Raise),
        Calcit::Str(Arc::from("match: no matching branch for Data value")),
      ])
    }
  };
  for tag in DATA_VIEW_VARIANTS.iter().rev() {
    let Some((_, binding, body)) = arms.iter().find(|(arm_tag, _, _)| arm_tag == tag) else {
      continue;
    };
    let Some(predicate) = data_view_predicate(tag, file_ns) else {
      return Ok(None);
    };
    let mut test = generated_call(vec![predicate, value_sym.to_owned()]);
    if matches!(*tag, "enum" | "struct") {
      // `data-view` screens definitions into `:other` first, and `enum?` rejects an EnumDef.
      test = generated_if(
        generated_core_call("enum-def?", vec![value_sym.to_owned()], file_ns),
        Calcit::Bool(false),
        generated_if(
          generated_core_call("struct-def?", vec![value_sym.to_owned()], file_ns),
          Calcit::Bool(false),
          test,
          file_ns,
        ),
        file_ns,
      );
    }
    chain = generated_if(test, bind_payload(binding, body), chain, file_ns);
  }

  if checking {
    note_legacy_migration_core_call(calcit::CORE_NS, "data-view", derive_list_call_expr_location(call), file_ns);
  }
  let lowered = generated_let(value_sym, call[1].to_owned(), chain, file_ns);
  Ok(Some(phase.process(
    &lowered,
    PreprocessContext::new(ctx.scope_defs, ctx.scope_types, file_ns, ctx.check_warnings, ctx.call_stack),
  )?))
}
