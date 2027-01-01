//! Enum `match` preprocessing, exhaustiveness checking, and indexed match table construction.

use super::match_lowering::try_lower_literal_match;
use super::nested_match::try_desugar_nested_match;
use super::*;

pub(in crate::runner::preprocess) fn resolve_enum_type_for_match(
  type_ref: &CalcitTypeAnnotation,
  file_ns: &str,
  scope_types: &ScopeTypes,
) -> Option<calcit::CalcitEnumDef> {
  if let Some(enum_def) = type_ref.resolve_to_enum() {
    return Some(enum_def);
  }
  let CalcitTypeAnnotation::TypeRef(name, _) = type_ref else {
    return None;
  };
  let stripped = name.trim_start_matches('\'').trim_start_matches(':');
  let short_name = stripped.rsplit('/').next().unwrap_or(stripped);
  if let Some(local_type) = scope_types.get(stripped).or_else(|| scope_types.get(short_name)) {
    if let CalcitTypeAnnotation::EnumDef(enum_def) = local_type.as_ref() {
      return Some(enum_def.as_ref().to_owned());
    }
    if let Some(enum_def) = local_type.resolve_to_enum() {
      return Some(enum_def);
    }
  }
  let (target_ns, target_def) = if let Some((ns, def)) = stripped.rsplit_once('/') {
    (Arc::from(ns), Arc::from(def))
  } else if program::has_def_code(file_ns, stripped) {
    (Arc::from(file_ns), Arc::from(stripped))
  } else if let Some(target_ns) = program::lookup_def_target_in_import(file_ns, stripped) {
    (target_ns, Arc::from(stripped))
  } else {
    (Arc::from(calcit::CORE_NS), Arc::from(stripped))
  };
  match resolve_program_value_for_preprocess(&target_ns, &target_def, None) {
    Some(Calcit::EnumDef(enum_def)) => Some(enum_def.as_ref().to_owned()),
    Some(Calcit::Struct(struct_value)) => calcit::CalcitEnumDef::from_struct(struct_value).ok(),
    _ => None,
  }
}

fn format_enum_variant_tags(enum_def: &calcit::CalcitEnumDef) -> String {
  enum_def
    .variants()
    .iter()
    .map(|variant| format!(":{}", variant.tag.ref_str()))
    .collect::<Vec<_>>()
    .join(", ")
}

fn is_match_wildcard(pattern: &Calcit) -> bool {
  matches!(
    pattern,
    Calcit::Symbol { sym, .. } | Calcit::Local(CalcitLocal { sym, .. }) if sym.as_ref() == "_"
  )
}

/// Arrange validated match branches by enum declaration slot. The final slot
/// stores an optional trailing wildcard branch. Decline forms whose source
/// order carries semantics that an indexed table cannot preserve.
pub(in crate::runner::preprocess) fn build_indexed_match_table(
  enum_def: &calcit::CalcitEnumDef,
  branches: &[Calcit],
) -> Option<Calcit> {
  let mut slots = vec![Calcit::Nil; enum_def.variants().len() + 1];
  let wildcard_slot = enum_def.variants().len();

  for (branch_idx, branch) in branches.iter().enumerate() {
    let Calcit::List(pair) = branch else { return None };
    if pair.len() != 2 {
      return None;
    }
    let pattern = &pair[0];
    if is_match_wildcard(pattern) {
      if branch_idx + 1 != branches.len() || !matches!(slots[wildcard_slot], Calcit::Nil) {
        return None;
      }
      branch.clone_into(&mut slots[wildcard_slot]);
      continue;
    }

    let Calcit::List(pattern_items) = pattern else { return None };
    let Some(Calcit::Tag(tag)) = pattern_items.first() else {
      return None;
    };
    let variant_idx = enum_def.variant_index(tag)?;
    if !matches!(slots[variant_idx], Calcit::Nil) {
      return None;
    }
    branch.clone_into(&mut slots[variant_idx]);
  }

  Some(Calcit::from(CalcitList::Vector(slots)))
}

/// Preprocess `match` syntax and perform exhaustiveness checking.
/// Input form (pair-based): `(match <value> (<pattern1> <body1>) (<pattern2> <body2>) ...)`
///
/// Each pattern is either:
/// - a list `(:tag binding1 binding2 ...)` for enum variant matching
/// - the symbol `_` for a wildcard/default case
pub(in crate::runner::preprocess) fn preprocess_match(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  process_match(head, head_ns, args, ctx, MacroSourcePhase::Check)
}

pub(in crate::runner::preprocess) fn process_match(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
  mut phase: MacroSourcePhase,
) -> Result<Calcit, CalcitErr> {
  let checking = matches!(phase, MacroSourcePhase::Check);
  // A generated lowering (for example typed `get` binding its receiver) can
  // re-preprocess an already indexed match `(match value EnumDef table)`.
  // Its branches were checked and compiled into the table; keep the form.
  if args.len() == 3 && matches!(args.get(1), Some(Calcit::EnumDef(_))) {
    return Ok(Calcit::from(args.push_left(Calcit::Syntax(head.to_owned(), Arc::from(head_ns)))));
  }
  if args.is_empty() {
    return Err(
      CalcitErr::use_msg_stack(
        CalcitErrKind::Syntax,
        "match expected a value expression and branches".to_owned(),
        ctx.call_stack,
      )
      .with_code("E_MATCH_SHAPE"),
    );
  }

  // After the value, remaining args are pairs: (pattern body) (pattern body) ...
  // Each pair is a 2-element list where first is the pattern and second is the body.
  // Cirru naturally creates this when each branch is on its own indented line.
  let branch_count = args.len() - 1;
  if branch_count == 0 {
    return Err(
      CalcitErr::use_msg_stack(
        CalcitErrKind::Syntax,
        "match expected value followed by (pattern body) pairs, got 0 branches".to_owned(),
        ctx.call_stack,
      )
      .with_code("E_MATCH_SHAPE"),
    );
  }

  if let Some(desugared) = try_desugar_nested_match(head, head_ns, args, ctx, &mut phase)? {
    return Ok(desugared);
  }

  if let Some(lowered) = try_lower_literal_match(args, ctx, &mut phase)? {
    return Ok(lowered);
  }

  let mut xs: Vec<Calcit> = vec![Calcit::Syntax(head.to_owned(), Arc::from(head_ns))];

  // Each branch body produces the match's value, so it takes the type
  // expected from the match (#2733). The matched value never does.
  let expected = if checking { tail_context::take_for_current() } else { None };

  // Preprocess the value expression.
  let value_form = phase.process(
    args.first().unwrap(),
    PreprocessContext::new(ctx.scope_defs, ctx.scope_types, ctx.file_ns, ctx.check_warnings, ctx.call_stack),
  )?;

  // Try to infer enum type from the value expression for exhaustiveness checking
  // and payload typing. Applied generic arguments are kept so a matched payload
  // can be specialized instead of falling back to Dynamic.
  let inferred_match_type = infer_type_from_expr(&value_form, ctx.scope_types);
  if let Some(union_def) = inferred_match_type.as_deref().and_then(union_types::union_of_type) {
    // Pass `expected` directly into `phase.process_expected` so the lowered
    // `&let` / `if` chain forwards the offer to each branch body in Check mode.
    return union_types::lower_union_match(&union_def, &value_form, args, ctx, &mut phase, expected);
  }
  let resolve_match_enum =
    |annotation: &Arc<CalcitTypeAnnotation>| -> Option<(calcit::CalcitEnumDef, Arc<Vec<Arc<CalcitTypeAnnotation>>>)> {
      let qualified = match annotation.as_ref() {
        CalcitTypeAnnotation::TypeRef(..) | CalcitTypeAnnotation::TypeSlot(_) => {
          resolve_namespace_type_refs_for_body(annotation.clone(), ctx.file_ns)
        }
        _ => annotation.clone(),
      };
      let unfolded = match qualified.as_ref() {
        CalcitTypeAnnotation::TypeRef(..) | CalcitTypeAnnotation::TypeSlot(_) => {
          calcit::with_type_annotation_warning_context(format!("{}/match", ctx.file_ns), || {
            CalcitTypeAnnotation::expand_value_type_aliases(&qualified)
          })
        }
        _ => qualified,
      };
      match unfolded.as_ref() {
        CalcitTypeAnnotation::Enum(enum_ref, args) if !calcit::is_internal_anonymous_enum_def(enum_ref) => {
          Some((enum_ref.as_ref().to_owned(), args.clone()))
        }
        CalcitTypeAnnotation::TypeRef(_, args) => resolve_enum_type_for_match(unfolded.as_ref(), ctx.file_ns, ctx.scope_types)
          .or_else(|| resolve_enum_type_for_match(annotation.as_ref(), ctx.file_ns, ctx.scope_types))
          .map(|enum_ref| (enum_ref, args.clone())),
        _ => None,
      }
    };
  let enum_match = inferred_match_type.as_ref().and_then(resolve_match_enum);
  let enum_def = enum_match.as_ref().map(|(enum_def, _)| enum_def);
  if union_types::has_type_pattern(args) {
    let variant_hint = enum_def
      .filter(|def| !def.variants().is_empty())
      .map(|def| {
        format!(
          "; use a tag pattern matching one of its variants: {}",
          format_enum_variant_tags(def)
        )
      })
      .unwrap_or_default();
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "type patterns such as `(String s)` need a value whose static type is a defunion; this value has type {}{variant_hint}",
        inferred_match_type
          .as_deref()
          .map(|annotation| annotation.to_brief_string())
          .unwrap_or_else(|| "unknown".to_owned())
      ),
      "E_MATCH_SHAPE",
      ctx.call_stack,
      args.first().and_then(|value| value.get_location()),
    ));
  }
  let explicitly_open_match = explicit_open::reads_explicitly_open_local(&value_form);
  let mut enum_bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  if let Some((enum_def, applied_args)) = enum_match.as_ref() {
    for (name, applied) in enum_def.generics().iter().zip(applied_args.iter()) {
      // An explicitly open payload is evidence, not an unbound variable that
      // a branch join or a declared trait bound may narrow later.
      enum_bindings.insert(name.clone(), applied.clone());
    }
    for bound in enum_def.where_bounds() {
      if !enum_bindings.contains_key(&bound.name)
        && let Some(trait_type) = resolve_where_bound_type_for_body(bound, ctx.file_ns)
      {
        enum_bindings.insert(bound.name.clone(), trait_type);
      }
    }
  }

  let matches_option = checking && nominal_enum_expression_name(&value_form, ctx.scope_types).as_deref() == Some("Option");
  xs.push(value_form);

  // Collect matched tags for exhaustiveness checking.
  let mut matched_tags: Vec<Arc<str>> = vec![];
  let mut has_wildcard = false;
  // Each arm starts from the same incoming evidence. Effects from one arm
  // must reach the continuation, but must not change a mutually exclusive arm.
  let mut joined_scope_types = ctx.scope_types.clone();

  // Iterate branch pairs: each arg after value is (pattern body).
  for branch_idx in 1..args.len() {
    let branch = &args[branch_idx];
    let pair = match branch {
      Calcit::List(pair_xs) if pair_xs.len() == 2 => pair_xs,
      other => {
        return Err(
          CalcitErr::use_msg_stack_location(
            CalcitErrKind::Syntax,
            format!("match branch expected a 2-element list (pattern body), got: {other}"),
            ctx.call_stack,
            other.get_location(),
          )
          .with_code("E_MATCH_SHAPE"),
        );
      }
    };
    let pattern = &pair[0];
    let body = &pair[1];

    match pattern {
      // Wildcard: `_`
      Calcit::Symbol { sym, .. } if sym.as_ref() == "_" => {
        if checking && branch_idx + 1 != args.len() {
          return Err(
            CalcitErr::use_msg_stack_location(
              CalcitErrKind::Syntax,
              "match wildcard `_` must be the last branch".to_owned(),
              ctx.call_stack,
              pattern.get_location(),
            )
            .with_code("E_MATCH_SHAPE"),
          );
        }
        has_wildcard = true;
        let mut body_types = ctx.scope_types.clone();
        let processed_body = phase.process_expected(
          body,
          PreprocessContext::new(ctx.scope_defs, &mut body_types, ctx.file_ns, ctx.check_warnings, ctx.call_stack),
          expected.clone(),
        )?;
        propagate_scope_widening(&mut joined_scope_types, &body_types, &ScopeTypes::new(), None);
        xs.push(Calcit::from(CalcitList::from(&[pattern.to_owned(), processed_body])));
      }
      // Tag pattern: (:tag binding1 binding2 ...)
      Calcit::List(pat_xs) if !pat_xs.is_empty() => {
        let pat_tag = match &pat_xs[0] {
          Calcit::Tag(t) => t.ref_str(),
          other => {
            let variant_hint = enum_def
              .filter(|def| !def.variants().is_empty())
              .map(|def| format!("; valid variants: {}", format_enum_variant_tags(def)))
              .unwrap_or_default();
            return Err(
              CalcitErr::use_msg_stack_location(
                CalcitErrKind::Syntax,
                format!("match pattern expected a tag as first element, got: {other}{variant_hint}"),
                ctx.call_stack,
                other.get_location(),
              )
              .with_code("E_MATCH_SHAPE"),
            );
          }
        };

        // Validate variant exists in enum and check arity.
        if checking && let Some(enum_def) = enum_def {
          if let Some(variant) = enum_def.find_variant_by_name(pat_tag) {
            if matched_tags.iter().any(|seen| seen.as_ref() == pat_tag) {
              gen_check_warning_code_at(
                format!(
                  "[Error] match: duplicated variant pattern `:{pat_tag}` on `{}`, later branch is unreachable, at {}/{}",
                  enum_def.name(),
                  ctx.file_ns,
                  ctx.call_stack.as_list().first().map(|f| f.def.as_ref()).unwrap_or("?")
                ),
                "E_MATCH_SHAPE",
                ctx.file_ns,
                pat_xs[0].get_location().or_else(|| pair[0].get_location()),
                ctx.check_warnings,
              );
            }
            let expected_arity = variant.arity();
            let actual_arity = pat_xs.len() - 1;
            if expected_arity != actual_arity {
              gen_check_warning_code(
                format!(
                  "[Error] match: variant `{}::{}` expects {} payload(s), but pattern binds {}, at {}/{}",
                  enum_def.name(),
                  pat_tag,
                  expected_arity,
                  actual_arity,
                  ctx.file_ns,
                  ctx.call_stack.as_list().first().map(|f| f.def.as_ref()).unwrap_or("?")
                ),
                "E_MATCH_SHAPE",
                ctx.file_ns,
                ctx.check_warnings,
              );
            }
          } else {
            let available: Vec<&str> = enum_def.variants().iter().map(|v| v.tag.ref_str()).collect();
            gen_check_warning_code(
              format!(
                "[Error] match: enum `{}` has no variant `:{pat_tag}`. Available: [{}], at {}/{}",
                enum_def.name(),
                available.join(", "),
                ctx.file_ns,
                ctx.call_stack.as_list().first().map(|f| f.def.as_ref()).unwrap_or("?")
              ),
              "E_ENUM_CONTRACT",
              ctx.file_ns,
              ctx.check_warnings,
            );
          }
        }

        matched_tags.push(Arc::from(pat_tag));
        if matches_option && pat_tag == "none" && matches!(body, Calcit::Nil) {
          warn_on_option_none_branch_erased_to_nil(&pat_xs[0], &xs[1], ctx.file_ns, ctx.call_stack);
        }

        // Create scope with bindings for the body.
        let mut body_defs = ctx.scope_defs.to_owned();
        let mut body_types = ctx.scope_types.clone();
        let mut processed_pattern: Vec<Calcit> = vec![pat_xs[0].to_owned()]; // Keep the tag

        for (bind_idx, binding) in pat_xs.iter().skip(1).enumerate() {
          match binding {
            Calcit::Symbol { sym, info, location } => {
              let is_ignored = sym.as_ref() == "_";
              if !is_ignored {
                body_defs.insert(sym.to_owned());
              }

              // Infer payload type from enum variant definition.
              let payload_type = enum_def
                .and_then(|e| e.find_variant_by_name(pat_tag))
                .and_then(|v| v.payload_types().get(bind_idx).cloned())
                .map(|payload| resolve_enum_payload_type(enum_def.expect("variant belongs to the matched enum"), payload))
                .map(|payload| payload.substitute_type_vars(&enum_bindings))
                .map(|payload| resolve_local_type_refs_for_body(payload, &body_types))
                .unwrap_or_else(|| crate::calcit::DYNAMIC_TYPE.clone());

              let local = Calcit::Local(CalcitLocal {
                idx: CalcitLocal::track_sym(sym),
                sym: sym.to_owned(),
                info: Arc::new(CalcitSymbolInfo {
                  at_ns: info.at_ns.to_owned(),
                  at_def: info.at_def.to_owned(),
                }),
                location: location.to_owned(),
                type_info: payload_type.clone(),
              });

              if !is_ignored {
                body_types.insert(sym.to_owned(), payload_type.clone());
                if !type_inference::is_statically_coherent_nominal_type(&payload_type) {
                  body_types.mark_incomplete_impls(sym.to_owned());
                }
              }
              processed_pattern.push(local);
            }
            other => {
              return Err(
                CalcitErr::use_msg_stack_location(
                  CalcitErrKind::Syntax,
                  format!("match pattern binding expected a symbol, got: {other}"),
                  ctx.call_stack,
                  other.get_location(),
                )
                .with_code("E_MATCH_SHAPE"),
              );
            }
          }
        }

        let mut payload_contracts = explicit_open::ExplicitOpenScope::new();
        for binding in processed_pattern.iter().skip(1) {
          let open =
            explicitly_open_match && matches!(binding, Calcit::Local(local) if contains_dynamic_type(local.type_info.as_ref()));
          payload_contracts.bind(binding, open);
        }
        let processed_body = phase.process_expected(
          body,
          PreprocessContext::new(&body_defs, &mut body_types, ctx.file_ns, ctx.check_warnings, ctx.call_stack),
          expected.clone(),
        )?;
        // Payload names are branch-local, even when they shadow outer names.
        for binding in processed_pattern.iter().skip(1) {
          if let Calcit::Local(local) = binding
            && local.sym.as_ref() != "_"
          {
            body_types.remove(&local.sym);
          }
        }
        propagate_scope_widening(&mut joined_scope_types, &body_types, &ScopeTypes::new(), None);
        xs.push(Calcit::from(CalcitList::from(&[
          Calcit::from(CalcitList::from(processed_pattern.as_slice())),
          processed_body,
        ])));
      }
      other => {
        let variant_hint = enum_def
          .filter(|def| !def.variants().is_empty())
          .map(|def| format!("; valid variants: {}", format_enum_variant_tags(def)))
          .unwrap_or_default();
        return Err(
          CalcitErr::use_msg_stack_location(
            CalcitErrKind::Syntax,
            format!("match pattern expected (:tag ...) or _, got: {other}{variant_hint}"),
            ctx.call_stack,
            other.get_location(),
          )
          .with_code("E_MATCH_SHAPE"),
        );
      }
    }
  }

  *ctx.scope_types = joined_scope_types;
  if let MacroSourcePhase::Prepare(constraints) = &mut phase {
    let branch_types = type_inference::match_branch_types(&CalcitList::from(xs.as_slice()), ctx.scope_types);
    constraints.join_branches(branch_types, ctx)?;
  }

  // Exhaustiveness checking.
  if checking
    && let Some(enum_def) = enum_def
    && !has_wildcard
  {
    let all_variants: BTreeSet<&str> = enum_def.variants().iter().map(|v| v.tag.ref_str()).collect();
    let covered: BTreeSet<&str> = matched_tags.iter().map(|t| t.as_ref()).collect();
    let missing: Vec<&str> = all_variants.difference(&covered).copied().collect();

    if !missing.is_empty() {
      gen_check_warning_code(
        format!(
          "[Error] match on `{}` is not exhaustive. Missing variant(s): [{}], at {}/{}",
          enum_def.name(),
          missing.iter().map(|t| format!(":{t}")).collect::<Vec<_>>().join(", "),
          ctx.file_ns,
          ctx.call_stack.as_list().first().map(|f| f.def.as_ref()).unwrap_or("?")
        ),
        "E_MATCH_NOT_EXHAUSTIVE",
        ctx.file_ns,
        ctx.check_warnings,
      );
    }
  }

  if let Some(enum_def) = enum_def
    && let Some(table) = build_indexed_match_table(enum_def, &xs[2..])
  {
    return Ok(Calcit::from(CalcitList::Vector(vec![
      xs[0].to_owned(),
      xs[1].to_owned(),
      Calcit::EnumDef(Arc::new(enum_def.to_owned())),
      table,
    ])));
  }

  Ok(Calcit::List(Arc::from(CalcitList::Vector(xs))))
}
