//! Preprocessing for `if` expressions, branch narrowing, and dead-branch pruning.

use super::*;

pub(in crate::runner::preprocess) fn preprocess_if(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  if args.len() < 2 {
    return preprocess_each_items(head, head_ns, args, ctx);
  }
  if args.len() > 3 {
    return Err(
      CalcitErr::use_msg_stack(
        CalcitErrKind::Syntax,
        format!("if expects 2 or 3 arguments, got {}", args.len()),
        ctx.call_stack,
      )
      .with_code("E_ARITY"),
    );
  }

  // Take the enclosing expected-type offer before preprocessing the condition
  // (never in tail position) and hand it symmetrically to both branches.
  let tail_signature = tail_context::take_for_current();

  let cond_form = preprocess_expr(
    args.first().unwrap(),
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;

  check_if_condition_is_bool(
    head_ns,
    args.first().unwrap(),
    &cond_form,
    args
      .first()
      .and_then(option_check_location)
      .or_else(|| preferred_source_call_location(None, ctx.call_stack)),
    ctx,
  );

  let raw_cond_is_bool_literal = matches!(args.first(), Some(Calcit::Bool(_)));
  let narrowing = condition_evidence::infer(&cond_form, ctx.scope_types);
  // Prune statically unreachable branches during `:cases` body verification, and
  // outside it whenever a non-literal condition is proven dead without side
  // effects (e.g. macro-expanded `struct?` / `list?` / `map?` dispatch under #2944).
  // Hand-written `if true` / `if false` literals keep checking both branches.
  let in_core_predicate_bool_guard = ctx.file_ns == calcit::CORE_NS
    && matches!(
      &cond_form,
      Calcit::List(items) if matches!(
        (items.first(), items.get(1)),
        (Some(Calcit::Proc(CalcitProc::BoolQuestion)), Some(Calcit::Local(local)))
          if local.info.at_ns.as_ref() == calcit::CORE_NS && matches!(local.info.at_def.as_ref(), "empty?" | "contains?")
      ) || matches!(
        (items.first(), items.get(1)),
        (Some(Calcit::Import(import)), Some(Calcit::Local(local)))
          if import.ns.as_ref() == calcit::CORE_NS
            && import.def.as_ref() == "bool?"
            && local.info.at_ns.as_ref() == calcit::CORE_NS
            && matches!(local.info.at_def.as_ref(), "empty?" | "contains?")
      )
    );
  let prune_dead_branches =
    !in_core_predicate_bool_guard && (in_case_body_verification() || (!raw_cond_is_bool_literal && narrowing.preserves_locals));
  let prune_true = prune_dead_branches && !narrowing.true_reachable && narrowing.false_reachable;
  let prune_false = prune_dead_branches && narrowing.true_reachable && !narrowing.false_reachable;

  let mut true_scope_types = ctx.scope_types.clone();
  let true_form = if prune_true {
    None
  } else {
    for (sym, inferred) in &narrowing.when_true {
      true_scope_types.refine(sym.clone(), inferred.clone());
    }
    let true_tail = tail_context::TailScope::offer(tail_signature.clone());
    let form = preprocess_expr(
      args.get(1).unwrap(),
      ctx.scope_defs,
      &mut true_scope_types,
      ctx.file_ns,
      ctx.check_warnings,
      ctx.call_stack,
    )?;
    drop(true_tail);
    Some(form)
  };

  let false_form = if prune_false {
    None
  } else if let Some(false_branch) = args.get(2) {
    let mut false_scope_types = ctx.scope_types.clone();
    for (sym, inferred) in &narrowing.when_false {
      false_scope_types.refine(sym.clone(), inferred.clone());
    }
    let _false_tail = tail_context::TailScope::offer(tail_signature);
    let form = preprocess_expr(
      false_branch,
      ctx.scope_defs,
      &mut false_scope_types,
      ctx.file_ns,
      ctx.check_warnings,
      ctx.call_stack,
    )?;
    if !matches!(cond_form, Calcit::Bool(true)) {
      propagate_scope_widening(ctx.scope_types, &false_scope_types, &narrowing.when_false, None);
    }
    Some(form)
  } else {
    None
  };
  if !prune_true && !matches!(cond_form, Calcit::Bool(false)) {
    propagate_scope_widening(ctx.scope_types, &true_scope_types, &narrowing.when_true, None);
  }

  let preserve_condition = |cond_form: Calcit, branch: Calcit| {
    if in_case_body_verification() || matches!(cond_form, Calcit::Bool(_)) {
      branch
    } else {
      // Preserve runtime evaluation and failure behavior of non-literal conditions
      // when pruning an unreachable branch outside `:cases` verification (#2944).
      generated_call(vec![
        Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from(head_ns)),
        Calcit::from(CalcitList::default()),
        cond_form,
        branch,
      ])
    }
  };
  if prune_false {
    return Ok(preserve_condition(cond_form, true_form.expect("live true branch was preprocessed")));
  }
  if prune_true {
    return Ok(preserve_condition(cond_form, false_form.unwrap_or(Calcit::Unit)));
  }

  let true_form = true_form.expect("live true branch was preprocessed");

  // P7: constant folding — eliminate dead branch only when condition is a Bool literal (#2881)
  match &cond_form {
    Calcit::Bool(true) => return Ok(true_form),
    Calcit::Bool(false) => return Ok(false_form.unwrap_or(Calcit::Unit)),
    _ => {}
  }

  let mut xs: FingerVec<Calcit> = FingerVec::from(&[Calcit::Syntax(head.to_owned(), Arc::from(head_ns))]);
  xs = xs.push_right(cond_form);
  xs = xs.push_right(true_form);
  if let Some(f) = false_form {
    xs = xs.push_right(f);
  }

  Ok(Calcit::List(Arc::new(xs.into())))
}
