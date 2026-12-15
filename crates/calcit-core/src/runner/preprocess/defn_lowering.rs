use super::*;

/// Maps a source-facing macro contract to the runtime type visible inside the macro body.
pub(super) fn macro_contract_body_type(contract: &MacroSyntaxType) -> Arc<CalcitTypeAnnotation> {
  match contract {
    MacroSyntaxType::SyntaxSymbol => Arc::new(CalcitTypeAnnotation::Symbol),
    MacroSyntaxType::SyntaxList => Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Syntax(Arc::new(
      MacroSyntaxType::Syntax,
    ))))),
    MacroSyntaxType::Syntax | MacroSyntaxType::Expr(_) => Arc::new(CalcitTypeAnnotation::Syntax(Arc::new(contract.clone()))),
  }
}

/// Builds body parameter types in required, optional, and rest binding order.
pub(super) fn strict_macro_body_parameter_types(signature: &MacroSignature) -> Vec<Arc<CalcitTypeAnnotation>> {
  let required_types = signature.required_inputs.iter().map(macro_contract_body_type);
  let optional_types = signature.optional_inputs.iter().map(|contract| {
    Arc::new(CalcitTypeAnnotation::Nullable(
      macro_contract_body_type(contract),
      NullableOrigin::Inferred,
    ))
  });
  let rest_type = signature
    .rest_input
    .iter()
    .map(|contract| Arc::new(CalcitTypeAnnotation::List(macro_contract_body_type(contract))));
  required_types.chain(optional_types).chain(rest_type).collect()
}

pub(super) fn reject_strict_nil_for_unit_return(
  fn_body: &[Calcit],
  declared_return_type: &Arc<CalcitTypeAnnotation>,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  call_stack: &CallStackList,
  call_location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  if !strict_types_enabled()
    || !should_emit_project_source_lint(file_ns)
    || !matches!(declared_return_type.as_ref(), CalcitTypeAnnotation::Unit)
  {
    return Ok(());
  }

  // Match the executable body used by runtime construction: surrounding
  // schema hints are removed, and an otherwise empty body returns Nil.
  let returned_expr = fn_body
    .iter()
    .rev()
    .find(|form| !crate::builtins::syntax::is_function_metadata_hint(form))
    .unwrap_or(&Calcit::Nil);
  let Some(actual_type) = resolve_type_value(returned_expr, scope_types) else {
    return Ok(());
  };
  if !matches!(actual_type.as_ref(), CalcitTypeAnnotation::Nil) {
    return Ok(());
  }

  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!(
      "function `{file_ns}/{def_name}` declares Unit but returns nil; replace the returned nil or legacy `;nil` with `&unit`, or end the body with an effect that already returns Unit"
    ),
    "E_NIL_FOR_UNIT",
    call_stack,
    find_preferred_macro_location(call_stack)
      .or(call_location)
      .or_else(|| returned_expr.get_location()),
  ))
}

/// How a value-position branch silently produces nil (#1554).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ImplicitNilBranch {
  /// `if` / `when` / `case` without a final branch.
  MissingElse,
  /// One branch is `nil` while the other carries a concrete value.
  NilJoin,
}

/// Choose the stricter implicit-nil branch candidate, preferring `MissingElse` over `NilJoin`.
fn prefer_implicit_nil_branch(
  current: Option<(ImplicitNilBranch, Option<NodeLocation>)>,
  candidate: Option<(ImplicitNilBranch, Option<NodeLocation>)>,
) -> Option<(ImplicitNilBranch, Option<NodeLocation>)> {
  match (current, candidate) {
    (Some(existing @ (ImplicitNilBranch::MissingElse, _)), _) => Some(existing),
    (_, Some(next @ (ImplicitNilBranch::MissingElse, _))) => Some(next),
    (Some(existing), _) => Some(existing),
    (None, next) => next,
  }
}

fn branch_definitely_unit_or_control(expr: &Calcit, scope_types: &ScopeTypes) -> bool {
  if type_inference::expression_definitely_diverges(expr) || matches!(expr, Calcit::Recur(_)) {
    return true;
  }
  if let Calcit::List(items) = expr {
    match items.first() {
      Some(Calcit::Proc(CalcitProc::Recur)) => return true,
      Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) => {
        if items.len() > 2
          && let Some(returned) = items.get(items.len() - 1)
        {
          let inner_scope = type_inference::core_let_scope(items, scope_types);
          return branch_definitely_unit_or_control(returned, &inner_scope);
        }
      }
      Some(Calcit::Syntax(CalcitSyntax::If, _)) => {
        if let Some(true_expr) = items.get(2) {
          return branch_definitely_unit_or_control(true_expr, scope_types)
            && items
              .get(3)
              .is_none_or(|false_expr| branch_definitely_unit_or_control(false_expr, scope_types));
        }
      }
      Some(Calcit::Syntax(CalcitSyntax::Match, _)) => {
        if let Some(branches) = type_inference::preprocessed_match_branches(items) {
          return !branches.is_empty()
            && branches.into_iter().all(|(pattern, branch)| {
              let mut branch_scope = scope_types.clone();
              type_inference::bind_pattern_scope(pattern, &mut branch_scope);
              branch_definitely_unit_or_control(branch, &branch_scope)
            });
        }
      }
      _ => {}
    }
  }
  resolve_type_value(expr, scope_types)
    .is_some_and(|annotation| matches!(annotation.as_ref(), CalcitTypeAnnotation::Unit | CalcitTypeAnnotation::Never))
}

/// Find the inner-most or enclosing implicit absence branch inside `let`, `if`,
/// `match`, or `try`. A nested expression that merely mentions nil is ordinary data.
pub(super) fn find_implicit_nil_branch(value: &Calcit, scope_types: &ScopeTypes) -> Option<(ImplicitNilBranch, Option<NodeLocation>)> {
  let Calcit::List(items) = value else {
    return None;
  };
  match items.first() {
    Some(Calcit::Syntax(CalcitSyntax::If, _)) => {
      let true_expr = items.get(2)?;
      // Prefer a coordinate written in this namespace; a branch produced wholly by a
      // library macro is not something the caller can edit.
      let location = || {
        items
          .iter()
          .skip(1)
          .find_map(|expr| find_calcit_location_matching(expr, |loc| loc.def.as_ref() != GENERATED_DEF))
      };
      let is_nil = |expr: &Calcit| {
        matches!(expr, Calcit::Nil)
          || resolve_type_value(expr, scope_types).is_some_and(|annotation| matches!(annotation.as_ref(), CalcitTypeAnnotation::Nil))
      };
      let Some(false_expr) = items.get(3) else {
        if let Some((kind, inner_location)) = find_implicit_nil_branch(true_expr, scope_types) {
          return match kind {
            ImplicitNilBranch::MissingElse => Some((ImplicitNilBranch::MissingElse, inner_location)),
            // An outer 2-arg `if` yields `&unit` when false even if its taken
            // branch is a nil join, so report the outer missing-else branch.
            ImplicitNilBranch::NilJoin => Some((ImplicitNilBranch::MissingElse, location())),
          };
        }
        // Any 2-arg `if` whose taken branch is not proven `Unit` / `Never` /
        // diverging / tail `recur` can mix `&unit` with another value (even
        // when the taken branch type is unresolved, e.g. `(if inner 1 :other)`).
        return (!branch_definitely_unit_or_control(true_expr, scope_types)).then(|| (ImplicitNilBranch::MissingElse, location()));
      };
      if let Some(inner) = prefer_implicit_nil_branch(
        find_implicit_nil_branch(true_expr, scope_types),
        find_implicit_nil_branch(false_expr, scope_types),
      ) {
        return Some(inner);
      }
      let carries_value = |expr: &Calcit| {
        !type_inference::expression_definitely_diverges(expr)
          && resolve_type_value(expr, scope_types).is_some_and(|annotation| {
            !matches!(
              annotation.as_ref(),
              CalcitTypeAnnotation::Nil
                | CalcitTypeAnnotation::Unit
                | CalcitTypeAnnotation::Never
                | CalcitTypeAnnotation::Nullable(_, _)
                | CalcitTypeAnnotation::Dynamic
            )
          })
      };
      let nil_join = (is_nil(true_expr) && carries_value(false_expr)) || (is_nil(false_expr) && carries_value(true_expr));
      nil_join.then(|| (ImplicitNilBranch::NilJoin, location()))
    }
    Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) => items.get(items.len().checked_sub(1)?).and_then(|returned| {
      // The binding pair is `items[1]`; only a body form can be the result.
      (items.len() > 2).then_some(returned)?;
      let inner_scope = type_inference::core_let_scope(items, scope_types);
      find_implicit_nil_branch(returned, &inner_scope)
    }),
    Some(Calcit::Syntax(CalcitSyntax::Match, _)) => type_inference::preprocessed_match_branches(items).and_then(|branches| {
      branches.into_iter().fold(None, |acc, (pattern, branch)| {
        let mut branch_scope = scope_types.clone();
        type_inference::bind_pattern_scope(pattern, &mut branch_scope);
        prefer_implicit_nil_branch(acc, find_implicit_nil_branch(branch, &branch_scope))
      })
    }),
    Some(Calcit::Syntax(CalcitSyntax::Try, _)) => items.get(1).and_then(|body| find_implicit_nil_branch(body, scope_types)),
    _ => None,
  }
}

/// `nil->option` is the explicit bridge from a possibly-nil value to `Option`, so
/// a nil-able branch is its intended argument.
pub(in crate::runner) fn is_nil_bridge_head(head: &Calcit) -> bool {
  matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == calcit::CORE_NS && def.as_ref() == "nil->option")
}

/// A nil branch in project source that the caller can edit, as reported by
/// `check_value_position_nil_branch`.
/// `fallback_location` is the enclosing source form, used when every part of
/// the branch is a literal without a coordinate of its own.
pub(super) fn reported_implicit_nil_branch(
  value: &Calcit,
  scope_types: &ScopeTypes,
  file_ns: &str,
  fallback_location: Option<&NodeLocation>,
) -> Option<(ImplicitNilBranch, NodeLocation)> {
  if file_ns.starts_with(calcit::CORE_NS) || !should_emit_project_source_lint(file_ns) {
    return None;
  }
  let (kind, location) = find_implicit_nil_branch(value, scope_types)?;
  location
    .or_else(|| fallback_location.filter(|location| location.def.as_ref() != GENERATED_DEF).cloned())
    .filter(|location| location.ns.as_ref() == file_ns)
    .map(|location| (kind, location))
}

/// Controls which implicit absence branches are rejected at a value position
/// (#1554): `RejectAll` rejects both else-less `if`/`when` (`&unit`) and
/// `nil`-joined branches (call/method arguments, `let` bindings, concrete and
/// `-> Unit` function returns whose taken branch carries a value), while
/// `AllowNilJoinOnly` lets `nil->option` and declared `Nullable` slots bridge
/// an explicit `if cond val nil` while still rejecting else-less `if`/`when`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NilBranchPolicy {
  /// Reject both else-less `if`/`when` (`Unit`) and `nil`-joined branches.
  RejectAll,
  /// Allow `if cond val nil` (whose absent exit is `nil`), while still rejecting
  /// else-less `if`/`when` (whose absent exit is `&unit`, not `nil`).
  AllowNilJoinOnly,
}

/// Enforce value-position nil-branch rules on a function body return expression.
/// Explicit `-> Dynamic` returns still allow explicit `nil` joins (`if cond val nil`)
/// via `AllowNilJoinOnly`, while rejecting 2-arg `if` (`MissingElse -> &unit`).
pub(super) fn check_function_return_nil_branch(
  body: &[Calcit],
  return_type: &CalcitTypeAnnotation,
  explicit_dynamic_return: bool,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
  fallback_location: Option<&NodeLocation>,
) -> Result<(), CalcitErr> {
  let expanded_return = CalcitTypeAnnotation::expand_value_type_aliases(&Arc::new(return_type.clone()));
  if matches!(
    expanded_return.as_ref(),
    CalcitTypeAnnotation::Nil | CalcitTypeAnnotation::Nullable(_, _)
  ) {
    return Ok(());
  }
  let policy = if matches!(expanded_return.as_ref(), CalcitTypeAnnotation::Dynamic) {
    if !explicit_dynamic_return {
      NilBranchPolicy::RejectAll
    } else {
      NilBranchPolicy::AllowNilJoinOnly
    }
  } else {
    NilBranchPolicy::RejectAll
  };
  let Some(returned_expr) = body
    .iter()
    .rev()
    .find(|form| !crate::builtins::syntax::is_function_metadata_hint(form))
  else {
    return Ok(());
  };
  check_value_position_nil_branch(
    returned_expr,
    "function return",
    policy,
    scope_types,
    file_ns,
    call_stack,
    fallback_location,
  )
}

/// Strict checking reports `E_IMPLICIT_NIL_BRANCH`; internal compatibility/analysis
/// modes (`strict_types_enabled() == false`) only note `W_IMPLICIT_NIL_BRANCH`.
pub(super) fn check_value_position_nil_branch(
  value: &Calcit,
  context: &str,
  policy: NilBranchPolicy,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
  fallback_location: Option<&NodeLocation>,
) -> Result<(), CalcitErr> {
  let Some((kind, location)) = reported_implicit_nil_branch(value, scope_types, file_ns, fallback_location) else {
    return Ok(());
  };
  if matches!(policy, NilBranchPolicy::AllowNilJoinOnly) && matches!(kind, ImplicitNilBranch::NilJoin) {
    return Ok(());
  }
  let reason = match kind {
    ImplicitNilBranch::MissingElse => {
      if matches!(policy, NilBranchPolicy::AllowNilJoinOnly) {
        "an `if` / `when` without an else yields `&unit` (not `nil`) when its condition is false"
      } else {
        "an `if` / `when` without an else yields Unit when its condition is false"
      }
    }
    ImplicitNilBranch::NilJoin => "one branch is `nil` while another carries a value",
  };
  let guidance = if matches!(policy, NilBranchPolicy::AllowNilJoinOnly) {
    "Use `if cond val nil` before `nil->option` or a `JsNullish` boundary, return `Option :some value` / `Option :none`, or add an explicit else value; keep the form in statement position if its result is unused"
  } else {
    "Return `Option :some value` / `Option :none` (wrap an existing nil with `nil->option`), or add an explicit else value; keep the form in statement position if its result is unused"
  };
  let message = format!("{reason}, and it is used as a value ({context}) in {file_ns}. {guidance}");
  if strict_types_enabled() {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      message,
      "E_IMPLICIT_NIL_BRANCH",
      call_stack,
      Some(location),
    ));
  }
  push_advisory(LocatedWarning::new_with_detail(
    format!("[Warn] {message}"),
    location,
    Some("W_IMPLICIT_NIL_BRANCH".to_owned()),
    None,
  ));
  Ok(())
}

/// Return constructor name and produced enum type for a bare zero-argument
/// `%name` function value. A list call is intentionally excluded.
pub(super) fn bare_zero_argument_enum_producer(
  value: &Calcit,
  scope_types: &ScopeTypes,
) -> Option<(Arc<str>, Arc<CalcitTypeAnnotation>)> {
  let name = match value {
    Calcit::Fn { info, .. } => info.name.clone(),
    Calcit::Import(CalcitImport { def, .. }) => def.clone(),
    Calcit::Symbol { sym, .. } => sym.clone(),
    Calcit::Local(local) => local.sym.clone(),
    _ => return None,
  };
  // `%name` is the source convention for enum-variant constructor functions.
  // Ordinary zero-argument functions that happen to return an enum stay
  // first-class values and continue through the normal Fn type checks.
  if !name.starts_with('%') {
    return None;
  }
  let signature = resolve_type_value(value, scope_types)?.resolve_to_fn()?;
  if !signature.arg_types.is_empty() || signature.rest_type.is_some() || signature.return_type.resolve_to_enum().is_none() {
    return None;
  }
  Some((name, signature.return_type.clone()))
}

/// Reject a bare enum constructor where the surrounding strict context
/// requires an enum value, descending through value-producing control flow.
pub(super) fn reject_strict_bare_enum_constructor_value(
  value: &Calcit,
  expected_type: &Arc<CalcitTypeAnnotation>,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  call_stack: &CallStackList,
  fallback_location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  if !strict_types_enabled() || !should_emit_project_source_lint(file_ns) || expected_type.resolve_to_enum().is_none() {
    return Ok(());
  }

  if let Calcit::List(items) = value {
    match items.first() {
      Some(Calcit::Syntax(CalcitSyntax::If, _)) => {
        for branch in items.iter().skip(2).take(2) {
          reject_strict_bare_enum_constructor_value(
            branch,
            expected_type,
            scope_types,
            file_ns,
            def_name,
            call_stack,
            fallback_location.clone(),
          )?;
        }
        return Ok(());
      }
      Some(Calcit::Syntax(CalcitSyntax::Match, _)) => {
        let branches: Vec<&Calcit> = match (items.get(2), items.get(3)) {
          (Some(Calcit::EnumDef(_)), Some(Calcit::List(table))) => {
            table.iter().filter(|branch| !matches!(branch, Calcit::Nil)).collect()
          }
          _ => items.iter().skip(2).collect(),
        };
        for branch in branches {
          if let Calcit::List(pair) = branch
            && let Some(branch_value) = pair.get(1)
          {
            reject_strict_bare_enum_constructor_value(
              branch_value,
              expected_type,
              scope_types,
              file_ns,
              def_name,
              call_stack,
              fallback_location.clone(),
            )?;
          }
        }
        return Ok(());
      }
      Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) => {
        if let Some(returned) = items.get(items.len().saturating_sub(1)) {
          return reject_strict_bare_enum_constructor_value(
            returned,
            expected_type,
            scope_types,
            file_ns,
            def_name,
            call_stack,
            fallback_location,
          );
        }
      }
      _ => {}
    }
  }

  let Some((constructor, produced_type)) = bare_zero_argument_enum_producer(value, scope_types) else {
    return Ok(());
  };
  let mut bindings = HashMap::new();
  if !produced_type
    .as_ref()
    .compatible_with_bindings(expected_type.as_ref(), &mut bindings)
  {
    return Ok(());
  }

  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!(
      "bare zero-argument enum constructor `{}` is used as a value in `{file_ns}/{def_name}`; expected `{}`, but the bare symbol is a function returning `{}`; invoke it as `({})`",
      constructor,
      expected_type.to_brief_string(),
      produced_type.to_brief_string(),
      constructor,
    ),
    "E_BARE_ENUM_CONSTRUCTOR_VALUE",
    call_stack,
    value.get_location().or(fallback_location),
  ))
}

/// Reject equality that compares enum constructor functions and can therefore
/// make the same missing invocation appear to pass.
pub(super) fn reject_strict_bare_enum_constructor_comparison(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if !strict_types_enabled()
    || !should_emit_project_source_lint(file_ns)
    || !matches!(canonical_absence_operation_name(head), Some("=" | "&="))
  {
    return Ok(());
  }

  let producers = args
    .iter()
    .filter_map(|value| {
      bare_zero_argument_enum_producer(value, scope_types).map(|(constructor, produced)| (value, constructor, produced))
    })
    .collect::<Vec<_>>();
  if producers.len() < 2 {
    return Ok(());
  }
  if !producers.iter().all(|(_, _, produced)| {
    let mut bindings = HashMap::new();
    produced.as_ref().compatible_with_bindings(producers[0].2.as_ref(), &mut bindings)
  }) {
    return Ok(());
  }

  let (value, constructor, produced_type) = &producers[0];
  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!(
      "comparison in `{file_ns}/{def_name}` uses bare zero-argument enum constructor `{}` as a value; both operands can compare as functions and mask the missing invocation; compare constructed `{}` values by writing `({})`",
      constructor,
      produced_type.to_brief_string(),
      constructor,
    ),
    "E_BARE_ENUM_CONSTRUCTOR_VALUE",
    call_stack,
    value.get_location().or_else(|| head.get_location()),
  ))
}

/// Rewrite a proven direct self-call only where its result is returned by the
/// current function. Resolved imports exclude local shadowing and indirect calls.
/// Every `recur` call it creates is pushed to `lowered_calls`, since those
/// calls never went through the source-level `recur` checks.
pub(super) fn lower_direct_self_tail_call(expr: &Calcit, ns: &str, def: &str, lowered_calls: &mut Vec<Calcit>) -> Option<Calcit> {
  let Calcit::List(items) = expr else { return None };
  match items.first() {
    Some(Calcit::Import(import)) if import.ns.as_ref() == ns && import.def.as_ref() == def => {
      let mut call = items.to_vec();
      call[0] = Calcit::Proc(CalcitProc::Recur);
      let call = Calcit::from(call);
      lowered_calls.push(call.clone());
      Some(call)
    }
    Some(Calcit::Syntax(CalcitSyntax::If, _)) => {
      let mut changed = false;
      let mut forms = items.to_vec();
      for branch in forms.iter_mut().skip(2) {
        if let Some(lowered) = lower_direct_self_tail_call(branch, ns, def, lowered_calls) {
          *branch = lowered;
          changed = true;
        }
      }
      changed.then(|| Calcit::from(forms))
    }
    Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) if items.len() > 2 => {
      let mut forms = items.to_vec();
      let last = forms.last_mut().expect("CoreLet has a body");
      let lowered = lower_direct_self_tail_call(last, ns, def, lowered_calls)?;
      *last = lowered;
      Some(Calcit::from(forms))
    }
    Some(Calcit::Syntax(CalcitSyntax::Match, _)) => {
      let mut changed = false;
      let mut forms = items.to_vec();
      let branch_start = if matches!(forms.get(2), Some(Calcit::EnumDef(_))) { 3 } else { 2 };
      if branch_start == 3 {
        if let Some(Calcit::List(table)) = forms.get_mut(3) {
          let mut branches = table.to_vec();
          for branch in &mut branches {
            if let Some(lowered) = lower_self_tail_match_branch(branch, ns, def, lowered_calls) {
              *branch = lowered;
              changed = true;
            }
          }
          if changed {
            forms[3] = Calcit::from(branches);
          }
        }
      } else {
        for branch in forms.iter_mut().skip(branch_start) {
          if let Some(lowered) = lower_self_tail_match_branch(branch, ns, def, lowered_calls) {
            *branch = lowered;
            changed = true;
          }
        }
      }
      changed.then(|| Calcit::from(forms))
    }
    _ => None,
  }
}

pub(super) fn lower_self_tail_match_branch(branch: &Calcit, ns: &str, def: &str, lowered_calls: &mut Vec<Calcit>) -> Option<Calcit> {
  let Calcit::List(pair) = branch else { return None };
  let body = pair.get(1)?;
  let lowered = lower_direct_self_tail_call(body, ns, def, lowered_calls)?;
  let mut forms = pair.to_vec();
  forms[1] = lowered;
  Some(Calcit::from(forms))
}

/// Keep expanded code for a type retry without freezing generated signatures.
pub(super) fn body_for_parameter_recheck(form: &Calcit) -> Calcit {
  if let Calcit::Local(local) = form {
    // Resolve lexical occurrences and bindings again against the new scope;
    // their old payload-free types are no longer valid evidence.
    return Calcit::Symbol {
      sym: local.sym.clone(),
      info: local.info.clone(),
      location: local.location.clone(),
    };
  }
  let Calcit::List(items) = form else { return form.clone() };
  if matches!(
    items.first(),
    Some(Calcit::Syntax(CalcitSyntax::Quote | CalcitSyntax::Quasiquote, _))
  ) {
    return form.clone();
  }
  if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::AssertType, _)))
    && items
      .get(1)
      .and_then(|target| resolve_type_value(target, &ScopeTypes::new()))
      .is_some_and(|annotation| type_inference::has_inferred_empty_slot(&annotation))
  {
    // Retain the original absence evidence only as an assertion obligation.
    // The assertion handler refreshes its input from the new lexical scope.
    return form.clone();
  }
  if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Match, _)))
    && let Some(branches) = type_inference::preprocessed_match_branches(items)
  {
    // Indexed matches contain a declaration and a slot table, not source
    // branch pairs. Recreate the equivalent pairs before binding payloads.
    let mut forms = items.iter().take(2).cloned().collect::<Vec<_>>();
    forms.extend(
      branches
        .into_iter()
        .map(|(pattern, body)| Calcit::from(vec![pattern.clone(), body.clone()])),
    );
    return Calcit::from(forms.iter().map(body_for_parameter_recheck).collect::<Vec<_>>());
  }
  let mut items = items.to_vec();
  if items.len() == 4
    && matches!(
      items.first(),
      Some(Calcit::Syntax(
        CalcitSyntax::ParseCirruEdnAs
          | CalcitSyntax::TryParseCirruEdnAs
          | CalcitSyntax::DecodeMapAs
          | CalcitSyntax::TryDecodeMapAs
          | CalcitSyntax::EncodeMapAs,
        _
      ))
    )
  {
    // Decoder handles are derived core metadata, not source arguments.
    // Rebuild the decoder from its retained type expression on the retry.
    items.pop_if(|last| crate::calcit::data_shape::DataShapeGraph::from_calcit_handle(last).is_some());
  }
  if (items.len() == 3 && matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::AnyBox, _))))
    || (items.len() == 4 && matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::AnyDowncast, _))))
  {
    // Canonical Any TypeId handles are derived core metadata; strip before recheck.
    items.pop_if(|last| calcit::CompiledAnyTypeId::from_calcit_handle(last).is_some());
  }
  if matches!(
    items.first(),
    Some(Calcit::Syntax(
      CalcitSyntax::Defn | CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport,
      _
    ))
  ) {
    // Macro-generated functions append this signature after their source
    // forms. Remove that one trailing copy, not the user's original hints.
    items.pop_if(|last| {
      matches!(
        last,
        Calcit::List(hint) if matches!(hint.call_kind(), CalcitCallKind::GeneratedFnHint | CalcitCallKind::TypedFnHint(_, true))
      )
    });
  }
  Calcit::from(items.iter().map(body_for_parameter_recheck).collect::<Vec<_>>())
}

/// Retained dependency or generated-location warnings can also be emitted by
/// replay. Compare complete diagnostics, and only across these two traversals.
pub(super) fn discard_duplicate_replay_warnings(warnings: &mut Vec<LocatedWarning>, checkpoint: usize, replayed_from: usize) {
  let replayed = warnings.split_off(replayed_from);
  for warning in replayed {
    if !warnings[checkpoint..replayed_from].contains(&warning) {
      warnings.push(warning);
    }
  }
}

// Preserve both lexical binders and nominal declaration provenance on replay.
pub(super) fn annotation_contains_pass_callback_inner(annotation: &CalcitTypeAnnotation, file_ns: &str, depth: usize) -> bool {
  if depth > 16 {
    return false;
  }
  match annotation {
    CalcitTypeAnnotation::Fn(signature) => {
      signature.is_pass_callback() || annotation_contains_pass_callback_inner(signature.return_type.as_ref(), file_ns, depth + 1)
    }
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Variadic(inner)
    | CalcitTypeAnnotation::Nullable(inner, _) => annotation_contains_pass_callback_inner(inner.as_ref(), file_ns, depth + 1),
    CalcitTypeAnnotation::Map(key, value) => {
      annotation_contains_pass_callback_inner(key.as_ref(), file_ns, depth + 1)
        || annotation_contains_pass_callback_inner(value.as_ref(), file_ns, depth + 1)
    }
    CalcitTypeAnnotation::Tuple(items) => items
      .iter()
      .any(|item| annotation_contains_pass_callback_inner(item.as_ref(), file_ns, depth + 1)),
    CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::Enum(_, args) => args
      .iter()
      .any(|arg| annotation_contains_pass_callback_inner(arg.as_ref(), file_ns, depth + 1)),
    CalcitTypeAnnotation::TypeRef(_, args) => {
      if args
        .iter()
        .any(|arg| annotation_contains_pass_callback_inner(arg.as_ref(), file_ns, depth + 1))
      {
        return true;
      }
      let qualified = resolve_namespace_type_refs_for_body(Arc::new(annotation.clone()), file_ns);
      qualified.resolve_to_fn().is_some_and(|signature| {
        signature.is_pass_callback() || annotation_contains_pass_callback_inner(signature.return_type.as_ref(), file_ns, depth + 1)
      })
    }
    CalcitTypeAnnotation::TypeSlot(name) => calcit::resolve_type_slot(name)
      .is_some_and(|resolved| annotation_contains_pass_callback_inner(resolved.as_ref(), file_ns, depth + 1)),
    _ => false,
  }
}

pub(super) fn annotation_contains_pass_callback(annotation: &CalcitTypeAnnotation, file_ns: &str) -> bool {
  annotation_contains_pass_callback_inner(annotation, file_ns, 0)
}

pub(super) fn collect_pattern_local_names(pattern: &Calcit, out: &mut HashSet<Arc<str>>) {
  let mut pending = vec![pattern];
  while let Some(node) = pending.pop() {
    match node {
      Calcit::Local(local) => {
        out.insert(local.sym.clone());
      }
      Calcit::List(items) => pending.extend(items.iter()),
      _ => {}
    }
  }
}

pub(super) fn expr_captures_pass_binding(
  expr: &Calcit,
  bound_names: &HashSet<Arc<str>>,
  outer_scope_types: &ScopeTypes,
  file_ns: &str,
) -> bool {
  match expr {
    Calcit::Local(local) => {
      if bound_names.contains(&local.sym) {
        return false;
      }
      if outer_scope_types
        .get(&local.sym)
        .is_some_and(|annotation| annotation_contains_pass_callback(annotation.as_ref(), file_ns))
      {
        return true;
      }
      !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic)
        && annotation_contains_pass_callback(local.type_info.as_ref(), file_ns)
    }
    Calcit::Symbol { sym, .. } => {
      !bound_names.contains(sym)
        && outer_scope_types
          .get(sym)
          .is_some_and(|annotation| annotation_contains_pass_callback(annotation.as_ref(), file_ns))
    }
    Calcit::List(items) => {
      if matches!(items.call_kind(), CalcitCallKind::TypedFnHint(_, _))
        || matches!(
          items.first(),
          Some(Calcit::Syntax(
            CalcitSyntax::Quote | CalcitSyntax::HintFn | CalcitSyntax::AssertType,
            _
          ))
        )
      {
        return false;
      }
      match items.first() {
        Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) if items.len() >= 3 => {
          let mut inner_bound = bound_names.clone();
          if let Some(Calcit::List(binding)) = items.get(1) {
            if let Some(init) = binding.get(1)
              && expr_captures_pass_binding(init, bound_names, outer_scope_types, file_ns)
            {
              return true;
            }
            if let Some(Calcit::Local(local)) = binding.first() {
              inner_bound.insert(local.sym.clone());
            }
          }
          items
            .iter()
            .skip(2)
            .any(|item| expr_captures_pass_binding(item, &inner_bound, outer_scope_types, file_ns))
        }
        Some(Calcit::Syntax(CalcitSyntax::Match, _)) => {
          if let Some(scrutinee) = items.get(1)
            && expr_captures_pass_binding(scrutinee, bound_names, outer_scope_types, file_ns)
          {
            return true;
          }
          if let Some(branches) = type_inference::preprocessed_match_branches(items) {
            branches.into_iter().any(|(pattern, body)| {
              let mut branch_bound = bound_names.clone();
              collect_pattern_local_names(pattern, &mut branch_bound);
              expr_captures_pass_binding(body, &branch_bound, outer_scope_types, file_ns)
            })
          } else {
            items
              .iter()
              .skip(2)
              .any(|item| expr_captures_pass_binding(item, bound_names, outer_scope_types, file_ns))
          }
        }
        Some(Calcit::Syntax(CalcitSyntax::Defn | CalcitSyntax::Defmacro, _)) => {
          let mut inner_bound = bound_names.clone();
          if let Some(Calcit::List(params)) = items.get(2) {
            for param in params.iter() {
              if let Calcit::Local(local) = param {
                inner_bound.insert(local.sym.clone());
              }
            }
          }
          items
            .iter()
            .skip(3)
            .any(|item| expr_captures_pass_binding(item, &inner_bound, outer_scope_types, file_ns))
        }
        _ => items
          .iter()
          .any(|item| expr_captures_pass_binding(item, bound_names, outer_scope_types, file_ns)),
      }
    }
    _ => false,
  }
}

pub(super) fn captures_pass_binding(params: &[Calcit], body: &[Calcit], outer_scope_types: &ScopeTypes, file_ns: &str) -> bool {
  let mut bound_names = HashSet::new();
  for param in params {
    if let Calcit::Local(local) = param {
      bound_names.insert(local.sym.clone());
    }
  }
  body
    .iter()
    .any(|item| expr_captures_pass_binding(item, &bound_names, outer_scope_types, file_ns))
}

pub(super) fn checked_function_hint(
  items: Vec<Calcit>,
  signature: Arc<CalcitFnTypeAnnotation>,
  generated: bool,
  declaring_ns: &str,
  lexical_types: &ScopeTypes,
) -> Calcit {
  let captured = resolve_local_type_refs_for_body(Arc::new(CalcitTypeAnnotation::Fn(signature)), lexical_types);
  let qualified = resolve_namespace_type_refs_for_body(captured, declaring_ns);
  let CalcitTypeAnnotation::Fn(signature) = qualified.as_ref() else {
    unreachable!("qualifying function references preserves its annotation kind")
  };
  Calcit::from(CalcitList::executable(
    items,
    CalcitCallKind::TypedFnHint(signature.clone(), generated),
  ))
}

/// Verify a `defn` body against every declared `:cases` specialization (#2736).
///
/// Each case re-preprocesses the body with that case's parameter types, rest type,
/// and lexical generics under static type-predicate branch pruning, then checks the
/// body's return expression against that case's declared return type. Traces and
/// post-lowering rewrites from speculative case passes are rolled back so the base
/// lowered definition remains the sole emitted runtime code.
#[allow(clippy::too_many_arguments)]
pub(super) fn verify_defn_cases(
  base_signature: &CalcitFnTypeAnnotation,
  base_async_invocation: bool,
  base_tail_result: Option<&tail_context::Expected>,
  def_name: &str,
  info: &Arc<CalcitSymbolInfo>,
  args: &CalcitList,
  zs: &[Calcit],
  param_symbols: &[Arc<str>],
  body_defs: &HashSet<Arc<str>>,
  has_marked_args: bool,
  tail_index: Option<usize>,
  definition_location: &NodeLocation,
  ctx: &mut PreprocessContext,
) -> Result<(), CalcitErr> {
  struct CaseTraceRestore {
    expressions: Option<usize>,
    usages: Option<usize>,
    rewrites: Option<post_lowering::Checkpoint>,
  }

  impl CaseTraceRestore {
    fn capture() -> Self {
      Self {
        expressions: SOURCE_EXPRESSION_TRACE.with(|trace| trace.borrow().as_ref().map(|trace| trace.expressions.len())),
        usages: RESOLVED_SOURCE_USAGE_TRACE.with(|trace| trace.borrow().as_ref().map(Vec::len)),
        rewrites: post_lowering::Scope::checkpoint(),
      }
    }
  }

  impl Drop for CaseTraceRestore {
    fn drop(&mut self) {
      if let Some(len) = self.expressions {
        SOURCE_EXPRESSION_TRACE.with(|trace| {
          if let Some(trace) = trace.borrow_mut().as_mut() {
            trace.expressions.truncate(len);
          }
        });
      }
      if let Some(len) = self.usages {
        RESOLVED_SOURCE_USAGE_TRACE.with(|trace| {
          if let Some(trace) = trace.borrow_mut().as_mut() {
            trace.truncate(len);
          }
        });
      }
      post_lowering::Scope::rollback(self.rewrites.take());
    }
  }

  let _case_mode = CaseBodyVerificationScope::enter();

  for (case_idx, raw_case) in base_signature.cases.iter().enumerate() {
    let _restore = CaseTraceRestore::capture();
    let case_label = format!(" (while verifying `:cases` #{} `{}`)", case_idx + 1, raw_case.describe());
    let mut case_fn = if raw_case.generics.is_empty() {
      raw_case.as_ref().clone()
    } else {
      raw_case.with_lexical_binders()
    };
    if base_async_invocation && !case_fn.is_async_invocation() {
      case_fn = case_fn.with_async_invocation();
    }
    let case_fn = Arc::new(case_fn);

    let mut case_body_types = ctx.scope_types.clone();
    case_body_types.clear_generics();
    for sym in param_symbols {
      case_body_types.shadow_parameter(sym);
    }
    case_body_types.bind_function_generics(&case_fn, ctx.file_ns);

    let case_parameter_types = case_fn
      .arg_types
      .iter()
      .enumerate()
      .map(|(idx, arg_type)| {
        let positional = unwrap_named_body_parameter_type(arg_type.clone(), param_symbols.get(idx));
        let local = resolve_local_type_refs_for_body(positional, &case_body_types);
        resolve_namespace_type_refs_for_body(local, ctx.file_ns)
      })
      .chain(case_fn.rest_type.iter().map(|rest_type| {
        let local = resolve_local_type_refs_for_body(rest_type.clone(), &case_body_types);
        Arc::new(CalcitTypeAnnotation::List(resolve_namespace_type_refs_for_body(local, ctx.file_ns)))
      }))
      .collect::<Vec<_>>();
    for (param_sym, arg_type) in param_symbols.iter().zip(case_parameter_types) {
      case_body_types.bind_parameter(param_sym.to_owned(), arg_type);
    }

    let mut case_zs = zs.to_vec();
    for param in &mut case_zs {
      if let Calcit::Local(local) = param
        && let Some(type_info) = case_body_types.get(&local.sym)
      {
        local.type_info = type_info.clone();
      }
      record_generic_source_local(param, &case_body_types);
    }
    let case_recur_param_types = param_symbols
      .iter()
      .map(|symbol| case_body_types.get(symbol).cloned().unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone()))
      .collect::<Vec<_>>();
    case_body_types.set_recur_parameters((!has_marked_args).then_some(case_recur_param_types.as_slice()));
    if info.at_ns.as_ref() == ctx.file_ns && info.at_def.as_ref() == def_name {
      case_body_types.mark_defn_parameters(param_symbols);
    }

    let mut case_proof_bindings = proof_provenance::BindingScope::new();
    for parameter in &case_zs {
      case_proof_bindings.bind(parameter, None, &case_body_types);
    }
    let mut case_explicit_open = explicit_open::ExplicitOpenScope::new();
    for parameter in &case_zs {
      let open = matches!(parameter, Calcit::Local(local) if contains_dynamic_type(local.type_info.as_ref()));
      case_explicit_open.bind(parameter, open);
    }

    let case_return_type = {
      let local = resolve_local_type_refs_for_body(case_fn.return_type.clone(), &case_body_types);
      resolve_namespace_type_refs_for_body(local, ctx.file_ns)
    };

    let case_warnings = RefCell::new(Vec::new());
    let mut case_processed_body: Vec<Calcit> = Vec::new();
    source_replay::Scope::rewind_function();

    let case_result = (|| -> Result<(), CalcitErr> {
      for (index, source) in args.iter().enumerate().skip(2) {
        if is_source_hint_form(source) {
          continue;
        }
        // Offer the same tail context that the executable base pass used, never a
        // case-only return target that would silently coerce tags/literals differently
        // from the emitted runtime body.
        let _tail = tail_context::TailScope::offer(if Some(index) == tail_index {
          base_tail_result.cloned()
        } else {
          None
        });
        let form = preprocess_expr(source, body_defs, &mut case_body_types, ctx.file_ns, &case_warnings, ctx.call_stack)?;
        condition_evidence::establish_normal_exit(&form, &mut case_body_types);
        case_processed_body.push(form);
      }

      if let Some(returned_expr) = case_processed_body.last() {
        reject_strict_bare_enum_constructor_value(
          returned_expr,
          &case_return_type,
          &case_body_types,
          ctx.file_ns,
          def_name,
          ctx.call_stack,
          ctx.call_location.clone().or_else(|| Some(definition_location.clone())),
        )?;
      }
      check_function_return_nil_branch(
        &case_processed_body,
        case_return_type.as_ref(),
        matches!(
          CalcitTypeAnnotation::expand_value_type_aliases(&case_return_type).as_ref(),
          CalcitTypeAnnotation::Dynamic
        ),
        &case_body_types,
        ctx.file_ns,
        ctx.call_stack,
        Some(definition_location),
      )?;
      reject_strict_nil_for_unit_return(
        &case_processed_body,
        &case_return_type,
        &case_body_types,
        ctx.file_ns,
        def_name,
        ctx.call_stack,
        ctx.call_location.clone().or_else(|| Some(definition_location.clone())),
      )?;
      check_function_return_type(
        &case_processed_body,
        &case_return_type,
        case_fn.is_async_invocation(),
        &case_body_types,
        (!has_marked_args).then_some(case_recur_param_types.as_slice()),
        CallTypeCheckInfo {
          file_ns: ctx.file_ns,
          def_name,
          call_location: case_processed_body
            .iter()
            .rev()
            .find(|form| !crate::builtins::syntax::is_function_metadata_hint(form))
            .and_then(Calcit::get_location)
            .and_then(|returned| find_macro_location_in_def(ctx.call_stack, &returned.ns, &returned.def))
            .or_else(|| find_preferred_macro_location(ctx.call_stack).filter(|location| location.def.as_ref() != GENERATED_DEF))
            .or_else(|| ctx.call_location.clone())
            .or_else(|| {
              ctx
                .call_stack
                .0
                .first()
                .map(|frame| NodeLocation::new(frame.ns.to_owned(), frame.def.to_owned(), Arc::new(vec![])))
            })
            .or_else(|| Some(definition_location.clone())),
        },
        &case_warnings,
      )
      .map_err(|mut error| {
        error.stack = ctx.call_stack.clone();
        error
      })
    })();

    let mut parent_warnings = ctx.check_warnings.borrow_mut();
    for mut warning in case_warnings.into_inner() {
      let already_reported = parent_warnings.iter().any(|existing| {
        existing.code() == warning.code() && existing.location() == warning.location() && existing.message() == warning.message()
      });
      if !already_reported {
        warning.append_message(&case_label);
        parent_warnings.push(warning);
      }
    }
    drop(parent_warnings);

    if let Err(mut error) = case_result {
      error.msg.push_str(&case_label);
      return Err(error);
    }
  }

  Ok(())
}

pub fn preprocess_defn(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  // println!("defn args: {}", primes::CrListWrap(args.to_owned()));
  let mut xs: FingerVec<Calcit> = FingerVec::from(&[Calcit::Syntax(head.to_owned(), Arc::from(head_ns))]);
  match (args.first(), args.get(1)) {
    (
      Some(Calcit::Symbol {
        sym: def_name,
        info,
        location,
        ..
      }),
      Some(Calcit::List(ys)),
    ) => {
      let mut body_defs: HashSet<Arc<str>> = ctx.scope_defs.to_owned();
      let mut body_types: ScopeTypes = ctx.scope_types.clone();
      let mut param_symbols: Vec<Arc<str>> = vec![];
      let mut has_marked_args = false; // Track if function has & markers
      let source_owned = program::has_def_code(ctx.file_ns, def_name.as_ref());
      let generated_by_macro = call_stack_contains_macro(ctx.call_stack) && !source_owned;

      if ys
        .iter()
        .any(|arg| matches!(arg, Calcit::Symbol { sym, .. } if sym.as_ref() == "?"))
      {
        return Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Type,
          "legacy `?` optional parameter syntax was removed in 0.48.0; remove `?`, declare trailing parameters as Option<T>, and omit trailing arguments or pass `Option :some value` / `Option :none` explicitly",
          "E_LEGACY_OPTIONAL_PARAM",
          ctx.call_stack,
          find_preferred_macro_location(ctx.call_stack).or_else(|| {
            Some(NodeLocation::new(
              info.at_ns.to_owned(),
              info.at_def.to_owned(),
              location.to_owned().unwrap_or_default(),
            ))
          }),
        ));
      }

      xs = xs.push_right(Calcit::Symbol {
        sym: def_name.to_owned(),
        info: Arc::new(CalcitSymbolInfo {
          at_ns: info.at_ns.to_owned(),
          at_def: info.at_def.to_owned(),
        }),
        location: location.to_owned(),
      });
      let mut zs = vec![];

      ys.traverse_result(&mut |y| {
        match y {
          Calcit::Syntax(CalcitSyntax::ArgSpread, _)
          | Calcit::Syntax(CalcitSyntax::MacroInterpolate, _)
          | Calcit::Syntax(CalcitSyntax::MacroInterpolateSpread, _) => {
            has_marked_args = true; // Mark that this function has special args
            if matches!(head, CalcitSyntax::Defn) && matches!(y, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) {
              let variadic_location = find_preferred_macro_location(ctx.call_stack).or_else(|| {
                Some(NodeLocation::new(
                  info.at_ns.to_owned(),
                  info.at_def.to_owned(),
                  location.to_owned().unwrap_or_default(),
                ))
              });
              note_deprecated_user_variadic_defn(def_name.as_ref(), variadic_location, ctx.file_ns);
            }
            zs.push(y.to_owned());
            Ok(())
          }
          Calcit::Symbol {
            sym,
            info,
            location: arg_location,
            ..
          } => {
            param_symbols.push(sym.to_owned());
            let loc = NodeLocation::new(
              info.at_ns.to_owned(),
              info.at_def.to_owned(),
              arg_location.to_owned().unwrap_or_default(),
            );
            check_symbol(sym, args, loc, ctx.check_warnings);
            body_types.shadow_parameter(sym);
            let s = Calcit::Local(CalcitLocal {
              idx: CalcitLocal::track_sym(sym),
              sym: sym.to_owned(),
              info: Arc::new(CalcitSymbolInfo {
                at_ns: info.at_ns.to_owned(),
                at_def: info.at_def.to_owned(),
              }),
              location: arg_location.to_owned(),
              type_info: crate::calcit::DYNAMIC_TYPE.clone(),
            });
            // println!("created local: {:?}", s);
            zs.push(s);

            // track local in scope
            body_defs.insert(sym.to_owned());
            Ok(())
          }
          // Compiler-generated rewrites may reprocess a callback that has
          // already passed through this function once. Preserve its typed
          // Local parameter nodes so the second pass is idempotent instead of
          // rejecting valid generated code as non-source syntax.
          Calcit::Local(local) => {
            param_symbols.push(local.sym.clone());
            body_defs.insert(local.sym.clone());
            body_types.shadow_parameter(&local.sym);
            if !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic) {
              body_types.bind_parameter(local.sym.clone(), local.type_info.clone());
            }
            zs.push(Calcit::Local(local.clone()));
            Ok(())
          }
          _ => Err(
            CalcitErr::use_msg_stack_location(
              CalcitErrKind::Type,
              format!("expected defn args to be symbols, got: {y}"),
              ctx.call_stack,
              y.get_location(),
            )
            .with_code("E_DEFN_ARGS_NOT_SYMBOLS"),
          ),
        }
      })?;
      // A macro can reach a different source definition while retaining its
      // caller in `at_def`. Only a real Snapshot definition owns a public
      // schema; nested named callbacks use their local expected function type.
      let source_top_level_definition = source_owned;
      let def_schema = if source_top_level_definition {
        let source = program::lookup_def_schema(ctx.file_ns, def_name.as_ref());
        match source.as_ref() {
          // The source contract stays canonical data. Its owned quantifiers
          // acquire rigid identities only in this definition's lexical body.
          CalcitTypeAnnotation::Fn(signature) if !signature.generics.is_empty() => {
            Arc::new(CalcitTypeAnnotation::Fn(Arc::new(signature.with_lexical_binders())))
          }
          _ => source,
        }
      } else {
        calcit::DYNAMIC_TYPE.clone()
      };
      if source_top_level_definition {
        body_types.clear_generics();
      }
      match def_schema.as_ref() {
        CalcitTypeAnnotation::Fn(signature) => body_types.bind_generics(&signature.generics),
        CalcitTypeAnnotation::Macro(signature) => body_types.bind_generics(&signature.generics),
        _ => {}
      }
      let strict_generated_by_macro = strict_types_enabled() && generated_by_macro;
      if matches!(head, CalcitSyntax::DefWasmImport) && !has_valid_wasm_import_body(args) {
        return Err(
          CalcitErr::use_msg_stack_location(
            CalcitErrKind::Syntax,
            "defwasm-import expects exactly two literal strings for the WASM module and field name",
            ctx.call_stack,
            Some(NodeLocation::new(
              info.at_ns.to_owned(),
              info.at_def.to_owned(),
              location.to_owned().unwrap_or_default(),
            )),
          )
          .with_code("E_DEFWASM_IMPORT_ARGS"),
        );
      }
      let definition_location = NodeLocation::new(
        info.at_ns.to_owned(),
        info.at_def.to_owned(),
        location.to_owned().unwrap_or_default(),
      );
      let lexical_generics = body_types.generic_names();
      let hint_signature = |form: &Calcit| {
        let annotation = CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form_in_scope(form, &lexical_generics)?;
        let annotation = resolve_local_type_refs_for_body(annotation, &body_types);
        match annotation.as_ref() {
          CalcitTypeAnnotation::Fn(signature) => Some((
            form.clone(),
            if matches!(def_schema.as_ref(), CalcitTypeAnnotation::Fn(_)) {
              signature.clone()
            } else {
              Arc::new(signature.with_lexical_binders())
            },
          )),
          _ => None,
        }
      };
      let generated_hint = |form: &Calcit| matches!(form, Calcit::List(items) if matches!(items.call_kind(), CalcitCallKind::GeneratedFnHint | CalcitCallKind::TypedFnHint(_, true)));
      // Lowering appends a proven signature for replay; it is not a second
      // source declaration. Prefer the original hint, retaining that derived
      // signature only when the function has no source-written declaration.
      let mut body_fn_hints = args.iter().skip(2).filter(|form| !generated_hint(form)).filter_map(hint_signature);
      // Keep a precise source-written hint coordinate when it belongs to the
      // caller. A hint originating in a macro definition belongs at its call.
      let hint_location = |source: Option<&Calcit>| {
        let original = source
          .and_then(|source| match source {
            Calcit::List(items) => derive_list_call_expr_location(items),
            _ => source.get_location(),
          })
          .unwrap_or_else(|| definition_location.clone());
        Some(
          find_preferred_macro_location(ctx.call_stack)
            .filter(|caller| caller.def.as_ref() != GENERATED_DEF && (caller.ns != original.ns || caller.def != original.def))
            .unwrap_or(original),
        )
      };
      let body_fn_hint = body_fn_hints.next();
      if let Some((source, _)) = body_fn_hints.next() {
        return Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Type,
          "a function may declare only one body hint-fn Map; combine its fields into one declaration",
          "E_SCHEMA_DEF_MISMATCH",
          ctx.call_stack,
          hint_location(Some(&source)),
        ));
      }
      let body_fn_hint = body_fn_hint.or_else(|| args.iter().skip(2).filter(|form| generated_hint(form)).find_map(hint_signature));
      let body_fn_hint_source = body_fn_hint.as_ref().map(|(source, _)| source.clone());
      let body_fn_hint_location = hint_location(body_fn_hint_source.as_ref());
      let body_fn_hint = body_fn_hint.map(|(_, signature)| signature);
      if let Some(signature) = &body_fn_hint
        && let Some(reason) = calcit::decode_boundary_shape_error(&CalcitTypeAnnotation::Fn(signature.clone()))
      {
        return Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Type,
          reason,
          "E_DECODE_BOUNDARY_SHAPE",
          ctx.call_stack,
          body_fn_hint_location,
        ));
      }
      if let Some(signature) = &body_fn_hint {
        unknown_type_names::reject_unknown_type_names(
          &format!("{}/{}", ctx.file_ns, def_name),
          "hint-fn",
          &Arc::new(CalcitTypeAnnotation::Fn(signature.clone())),
          ctx.file_ns,
          ctx.call_stack,
          body_fn_hint_location.clone(),
        )?;
        value_type_aliases::reject_value_type_aliases(
          &format!("{}/{}", ctx.file_ns, def_name),
          "hint-fn",
          &Arc::new(CalcitTypeAnnotation::Fn(signature.clone())),
          ctx.file_ns,
          ctx.call_stack,
          body_fn_hint_location.clone(),
        )?;
        trait_type_names::reject_trait_type_names(
          &format!("{}/{}", ctx.file_ns, def_name),
          "hint-fn",
          &Arc::new(CalcitTypeAnnotation::Fn(signature.clone())),
          ctx.file_ns,
          ctx.call_stack,
          body_fn_hint_location.clone(),
        )?;
        object_safety::reject_non_object_safe_dyn_traits(
          &format!("{}/{}", ctx.file_ns, def_name),
          "hint-fn",
          &Arc::new(CalcitTypeAnnotation::Fn(signature.clone())),
          ctx.file_ns,
          Some(ctx.scope_types),
          ctx.call_stack,
          body_fn_hint_location.clone(),
        )?;
      }
      if let Some(signature) = &body_fn_hint {
        ensure_annotation_slot_representatives(
          ctx.file_ns,
          &Arc::new(CalcitTypeAnnotation::Fn(signature.clone())),
          ctx.check_warnings,
          ctx.call_stack,
        )?;
      }
      if matches!(head, CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport)
        && !crate::snapshot::schema_annotation_is_missing(&def_schema)
      {
        reject_wasm_boundary_dynamic(
          head,
          ctx.file_ns,
          def_name.as_ref(),
          &def_schema,
          None,
          Some(definition_location.clone()),
          ctx.call_stack,
        )?;
      }
      // A zero-input helper has no caller-dependent parameter constraints.
      // Infer only absent contracts; an explicit Dynamic remains intentional.
      let infer_helper_schema = source_top_level_definition
        && matches!(head, CalcitSyntax::Defn)
        && ys.is_empty()
        && crate::snapshot::schema_annotation_is_missing(&def_schema)
        && program::lookup_def_ffi(ctx.file_ns, def_name.as_ref()).is_none()
        && body_fn_hint.is_none()
        && !args.iter().skip(2).any(CalcitTypeAnnotation::hint_form_marks_async);
      if source_top_level_definition {
        if !infer_helper_schema {
          reject_strict_whole_dynamic_public_schema(
            head,
            ctx.file_ns,
            def_name.as_ref(),
            &def_schema,
            body_fn_hint.is_some(),
            ctx.call_stack,
            Some(definition_location.clone()),
          )?;
        }
        reject_strict_unbound_type_slot_schema(
          ctx.file_ns,
          def_name.as_ref(),
          &def_schema,
          ctx.call_stack,
          Some(definition_location.clone()),
        )?;
        reject_strict_bare_container_public_schema(
          ctx.file_ns,
          def_name.as_ref(),
          &def_schema,
          ctx.call_stack,
          Some(definition_location.clone()),
        )?;
        union_types::reject_inline_union_schema(
          ctx.file_ns,
          def_name.as_ref(),
          &def_schema,
          ctx.call_stack,
          Some(definition_location.clone()),
        )?;
        unknown_type_names::reject_unknown_type_names(
          &format!("{}/{}", ctx.file_ns, def_name),
          "schema",
          &def_schema,
          ctx.file_ns,
          ctx.call_stack,
          Some(definition_location.clone()),
        )?;
        value_type_aliases::reject_value_type_aliases(
          &format!("{}/{}", ctx.file_ns, def_name),
          "schema",
          &def_schema,
          ctx.file_ns,
          ctx.call_stack,
          Some(definition_location.clone()),
        )?;
        trait_type_names::reject_trait_type_names(
          &format!("{}/{}", ctx.file_ns, def_name),
          "schema",
          &def_schema,
          ctx.file_ns,
          ctx.call_stack,
          Some(definition_location.clone()),
        )?;
        object_safety::reject_non_object_safe_dyn_traits(
          &format!("{}/{}", ctx.file_ns, def_name),
          "schema",
          &def_schema,
          ctx.file_ns,
          Some(ctx.scope_types),
          ctx.call_stack,
          Some(definition_location.clone()),
        )?;
        let schema_issues = validate_def_schema_during_preprocess(head, ctx.file_ns, def_name.as_ref(), ys, &def_schema);
        if !schema_issues.is_empty() {
          let details = schema_issues.join("\n  - ");
          return Err(CalcitErr::use_msg_stack_location_with_code(
            CalcitErrKind::Type,
            format!("schema mismatch while preprocessing definition:\n  - {details}"),
            "E_SCHEMA_DEF_MISMATCH",
            ctx.call_stack,
            Some(definition_location),
          ));
        }
      }

      // A registered JS implementation replaces this declaration's entire
      // Cirru body. Keep its checked callable interface, not a proof or
      // executable lowering of the unselected shadow implementation.
      if source_top_level_definition
        && matches!(head, CalcitSyntax::Defn)
        && info.at_ns.as_ref() == ctx.file_ns
        && info.at_def.as_ref() == def_name.as_ref()
        && let Some(ffi) = program::lookup_def_ffi(ctx.file_ns, def_name.as_ref())
        && crate::js_ffi_source::validate_js_source_in(&ffi, &def_schema, ctx.file_ns)
          .map_err(|message| {
            CalcitErr::use_msg_stack_location(CalcitErrKind::Type, message, ctx.call_stack, Some(definition_location.clone()))
              .with_code("E_JS_FFI_SOURCE_INVALID")
          })?
          .is_some()
      {
        validate_js_ffi_definition_target(
          "embedded JS FFI declaration",
          Some(definition_location.clone()),
          ctx.file_ns,
          def_name.as_ref(),
          ctx.call_stack,
        )?;
        let CalcitTypeAnnotation::Fn(signature) = def_schema.as_ref() else {
          unreachable!("validated JS implementations have an explicit Fn schema")
        };
        for (parameter, annotation) in zs.iter_mut().zip(signature.arg_types.iter()) {
          if let Calcit::Local(local) = parameter {
            local.type_info = resolve_namespace_type_refs_for_body(annotation.clone(), ctx.file_ns);
          }
        }
        xs = xs.push_right(Calcit::from(zs));
        xs = xs.push_right(Calcit::from(vec![
          Calcit::Syntax(CalcitSyntax::HintFn, Arc::from(ctx.file_ns)),
          signature.to_schema_calcit(),
        ]));
        return Ok(Calcit::from(xs));
      }

      // Inject declared argument types into the function body. Call-site checks alone are not
      // enough: without these bindings, local method dispatch and return inference inside a named
      // `defn` unnecessarily fall back to Dynamic. Anonymous callbacks read the offered contract.
      // The expected contract belongs to this function expression, not to
      // unrelated functions nested in its body or returned by a later macro.
      // A lambda in return position takes the enclosing declared result (#2637).
      let expected_context = tail_context::take_for_current().and_then(|expected| match expected.callback {
        Some(context) => Some(context.as_ref().clone()),
        None => expected
          .annotation
          .resolve_to_fn()
          .map(|signature| callback_parameter_context(signature, false, &[])),
      });
      let expected_callee_owned_generics = expected_context
        .as_ref()
        .map(|context| context.callee_owned_generics.clone())
        .unwrap_or_else(|| Arc::from([]));
      let borrows_capture_refinements =
        expected_context.as_ref().is_some_and(|context| context.immediate) && body_types.has_refinements();
      // A direct invocation runs after its already-checked arguments. An
      // escaping closure cannot borrow temporary facts about captured locals.
      if !expected_context.as_ref().is_some_and(|context| context.immediate) {
        invalidate_assignable_refinements(&mut body_types);
      }
      let has_contextual_contract = expected_context.as_ref().is_some_and(|context| context.member_inputs);
      let check_contextual_return = expected_context.as_ref().is_some_and(|context| context.check_return);
      let offered_return = expected_context.as_ref().and_then(|context| context.offered_return.clone());
      let expected_fn_schema = expected_context.map(|context| {
        let signature = context.signature;
        // A fixed callback context describes individual inputs, not a rest
        // binding's collected List. Do not mislabel that List as a String (or
        // another fixed input). Preserve the proven fixed prefix and the
        // independent result of handlers that never inspect their open rest.
        if signature.rest_type.is_none()
          && let Some(rest_index) = zs
            .iter()
            .position(|param| matches!(param, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
        {
          let fixed_count = zs[..rest_index].iter().filter(|param| matches!(param, Calcit::Local(_))).count();
          let mut context = signature.as_ref().clone();
          context.arg_types.truncate(fixed_count);
          Arc::new(context)
        } else {
          signature
        }
      });
      let has_body_fn_hint = body_fn_hint.is_some();
      // A source-written hint that repeats the callback contract is noise (#2636).
      let mut redundant_hint_pending = None;
      if !source_top_level_definition
        && let (Some(hint), Some(expected), Some(source), Some(location)) = (
          body_fn_hint.as_ref(),
          expected_fn_schema.as_ref(),
          body_fn_hint_source.as_ref(),
          body_fn_hint_location.as_ref(),
        )
        && !generated_hint(source)
        && should_emit_project_source_lint(ctx.file_ns)
        && location.ns.as_ref() == ctx.file_ns
      {
        match redundant_hint::compare_with_expected(hint, expected, &expected_callee_owned_generics, ctx.file_ns) {
          redundant_hint::HintRepeat::Whole => redundant_hint::record(location),
          redundant_hint::HintRepeat::InputsWithOpenResult => {
            redundant_hint_pending = Some((hint.return_type.clone(), location.clone()));
          }
          redundant_hint::HintRepeat::No => {}
        }
      }
      // Source-written inline defn and macro-expanded fn consume the same
      // parameter context. Neither owns the callee's temporary output variable.
      let infer_contextual_callback = !source_top_level_definition && !has_body_fn_hint && expected_fn_schema.is_some();
      let contextual_return_constraint = infer_contextual_callback.then(|| {
        expected_fn_schema
          .as_ref()
          .expect("a contextual callback has an expected signature")
          .return_type
          .clone()
      });
      let mut effective_fn_schema: Option<Arc<CalcitFnTypeAnnotation>> = body_fn_hint.or_else(|| match def_schema.as_ref() {
        CalcitTypeAnnotation::Fn(fn_annot) => Some(fn_annot.clone()),
        CalcitTypeAnnotation::Dynamic => expected_fn_schema.clone(),
        _ => None,
      });
      let mut function_generic_aliases = None;
      if source_owned
        && let CalcitTypeAnnotation::Fn(declared) = def_schema.as_ref()
        && let Some(effective) = effective_fn_schema.as_ref()
      {
        // Both annotations describe the same function. Missing body fields
        // inherit declarations; written assumptions must satisfy that public
        // callable contract before they authorize checking the body.
        let (merged, aliases) = match body_fn_hint_source.as_ref() {
          Some(source) => CalcitTypeAnnotation::overlay_surrounding_fn_hint(source, declared, effective),
          None => (effective.as_ref().clone(), None),
        };
        if body_fn_hint_source.is_some() {
          let mut declared_scope = body_types.clone();
          declared_scope.bind_function_generics(declared, ctx.file_ns);
          // Async is an existing source invocation property, not a new body
          // assumption about which argument values a public caller supplies.
          let expected = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(if merged.is_async_invocation() {
            declared.with_async_invocation()
          } else {
            declared.as_ref().clone()
          })));
          let actual = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(merged.clone())));
          // Compare imported names by their declaration: a `:refer`-imported
          // `Tree` and `fixture.model/Tree` are one type (#2577).
          let proved_expected = resolve_namespace_type_refs_for_body(expected.clone(), ctx.file_ns);
          let proved_actual = resolve_namespace_type_refs_for_body(actual.clone(), ctx.file_ns);
          if !declared_scope
            .call_type_proof(&[], std::slice::from_ref(&proved_expected), std::slice::from_ref(&proved_actual))
            .prove(&proved_actual, &proved_expected)
            .is_proven()
          {
            return Err(CalcitErr::use_msg_stack_location_with_code(
              CalcitErrKind::Type,
              format!("function body hint cannot prove the declared callable contract: body {actual}, declared {expected}"),
              "E_SCHEMA_DEF_MISMATCH",
              ctx.call_stack,
              body_fn_hint_location,
            ));
          }
        }
        function_generic_aliases = aliases;
        effective_fn_schema = Some(Arc::new(merged));
      }
      if matches!(head, CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport) {
        reject_wasm_boundary_dynamic(
          head,
          ctx.file_ns,
          def_name.as_ref(),
          &def_schema,
          effective_fn_schema.as_ref(),
          body_fn_hint_location.clone().or_else(|| {
            Some(NodeLocation::new(
              info.at_ns.to_owned(),
              info.at_def.to_owned(),
              location.to_owned().unwrap_or_default(),
            ))
          }),
          ctx.call_stack,
        )?;
      }
      if args.iter().skip(2).any(CalcitTypeAnnotation::hint_form_marks_async)
        && let Some(signature) = effective_fn_schema.as_ref()
      {
        effective_fn_schema = Some(Arc::new(signature.with_async_invocation()));
      }
      if let CalcitTypeAnnotation::Macro(signature) = def_schema.as_ref() {
        for (param_sym, type_info) in param_symbols.iter().zip(strict_macro_body_parameter_types(signature)) {
          body_types.bind_parameter(param_sym.clone(), type_info);
        }
      }
      if let Some(fn_annot) = &effective_fn_schema {
        if body_fn_hint_source.as_ref().is_some_and(|source| {
          CalcitTypeAnnotation::surrounding_fn_hint_declares(source, "args")
            || CalcitTypeAnnotation::surrounding_fn_hint_declares(source, "rest")
        }) {
          // Callable subtyping alone cannot turn a fixed source parameter
          // into the collected List represented by a rest binding.
          let issues = validate_def_schema_during_preprocess(
            head,
            ctx.file_ns,
            def_name.as_ref(),
            ys,
            &CalcitTypeAnnotation::Fn(fn_annot.clone()),
          );
          if !issues.is_empty() {
            return Err(CalcitErr::use_msg_stack_location_with_code(
              CalcitErrKind::Type,
              format!(
                "body hint schema mismatch while preprocessing definition:\n  - {}",
                issues.join("\n  - ")
              ),
              "E_SCHEMA_DEF_MISMATCH",
              ctx.call_stack,
              body_fn_hint_location,
            ));
          }
        }
        body_types.bind_function_generics(fn_annot, ctx.file_ns);
        if let Some(aliases) = function_generic_aliases.as_ref() {
          body_types.bind_generic_aliases(aliases);
        }
        let parameter_types = fn_annot
          .arg_types
          .iter()
          .enumerate()
          .map(|(idx, arg_type)| {
            let positional = unwrap_named_body_parameter_type(arg_type.clone(), param_symbols.get(idx));
            let local = resolve_local_type_refs_for_body(positional, &body_types);
            resolve_namespace_type_refs_for_body(local, ctx.file_ns)
          })
          .chain(fn_annot.rest_type.iter().map(|rest_type| {
            let local = resolve_local_type_refs_for_body(rest_type.clone(), &body_types);
            // A rest contract describes each trailing call argument, while the
            // source-level rest binding receives the collected arguments as a
            // List. Keep Variadic in the callable schema, not in the body.
            Arc::new(CalcitTypeAnnotation::List(resolve_namespace_type_refs_for_body(local, ctx.file_ns)))
          }))
          .collect::<Vec<_>>();
        for (param_sym, arg_type) in param_symbols.iter().zip(parameter_types) {
          // An explicit open parameter is part of the callable contract. Body
          // usage cannot silently replace it with the capability it needs.
          // Predicates may still narrow that parameter in their success branch.
          body_types.bind_parameter(param_sym.to_owned(), arg_type);
        }
      }

      // Keep the parameter nodes themselves typed as well, so expression-level inspection at the
      // declaration path reports the same annotation as references in the body.
      for param in &mut zs {
        if let Calcit::Local(local) = param
          && let Some(type_info) = body_types.get(&local.sym)
        {
          local.type_info = type_info.clone();
        }
        record_generic_source_local(param, &body_types);
      }
      let mut recur_param_types = param_symbols
        .iter()
        .map(|symbol| body_types.get(symbol).cloned().unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone()))
        .collect::<Vec<_>>();
      xs = xs.push_right(Calcit::from(zs.clone()));

      let mut to_skip = 2;
      let mut processed_body: Vec<Calcit> = vec![];

      if let CalcitTypeAnnotation::Fn(fn_annot) = def_schema.as_ref() {
        let schema_calcit = fn_annot.to_schema_calcit();
        let schema_hint = checked_function_hint(
          vec![Calcit::Syntax(CalcitSyntax::HintFn, Arc::from(ctx.file_ns)), schema_calcit],
          fn_annot.clone(),
          false,
          ctx.file_ns,
          ctx.scope_types,
        );
        processed_body.push(schema_hint.to_owned());
        xs = xs.push_right(schema_hint);
      }

      // Set current function features for FFI permission checks during body preprocessing.
      // Save previous state for restoration after the function body is processed.
      let prev_features = CURRENT_FN_FEATURES.with(|cell| {
        let mut guard = cell.borrow_mut();
        let old = guard.take();
        let mut current = match def_schema.as_ref() {
          CalcitTypeAnnotation::Macro(signature) => Some(signature.features.clone()),
          _ => effective_fn_schema.as_ref().map(|fn_annot| fn_annot.features.clone()),
        };
        // Capability inheritance is lexical, not a strict-typing feature: a
        // macro-generated definition body executes in the macro's capability
        // scope in every mode. Gating this on strict mode made lenient
        // migration planning reject host operations that strict `--check-only`
        // accepts, because the capability check is not gated on strict typing.
        if generated_by_macro && let Some(parent) = old.as_ref() {
          current = Some(match current {
            Some(features) => Arc::new(features.union(parent.as_ref()).cloned().collect()),
            None => parent.clone(),
          });
        }
        // Async changes invocation semantics; it is not an inheritable permission.
        // Preserve real capabilities without marking nested callbacks as async.
        *guard = current.map(lexical_function_features);
        old
      });
      let feature_scope = FunctionFeaturesScope {
        previous: prev_features.clone(),
      };
      let prev_open_reason = CURRENT_FN_OPEN_REASON.with(|cell| {
        let mut guard = cell.borrow_mut();
        let old = guard.take();
        let own = effective_fn_schema.as_ref().and_then(|fn_annot| fn_annot.open_reason.0);
        *guard = if !source_top_level_definition || generated_by_macro {
          own.or(old)
        } else {
          own
        };
        old
      });
      let _open_reason_scope = FunctionOpenReasonScope {
        previous: prev_open_reason,
      };
      let _host_nullish_scope = HostNullishReturnScope::enter(host_nullish_return_forms(
        args,
        effective_fn_schema.as_ref().is_some_and(|signature| {
          matches!(
            signature.return_type.as_ref(),
            CalcitTypeAnnotation::Nullable(_, NullableOrigin::JsHost)
          )
        }),
      ));
      let verify_cases_schema = if source_top_level_definition
        && matches!(head, CalcitSyntax::Defn)
        && info.at_ns.as_ref() == ctx.file_ns
        && info.at_def.as_ref() == def_name.as_ref()
        && let CalcitTypeAnnotation::Fn(signature) = def_schema.as_ref()
        && !signature.cases.is_empty()
        // Low-level core `:open :intrinsic` defs dispatch through internal `&`-primitives
        // and dynamic method fallbacks whose contracts are verified by core `:tests`.
        && signature.open_reason.0 != Some(calcit::FnOpenReason::Intrinsic)
      {
        Some(signature.clone())
      } else {
        None
      };
      let _source_replay_scope = source_replay::Scope::enter_function(
        ys,
        borrows_capture_refinements
          || verify_cases_schema.is_some()
          || (!source_top_level_definition
            && !has_marked_args
            && !has_body_fn_hint
            && recur_param_types
              .iter()
              .any(|parameter| type_inference::has_inferred_empty_slot(parameter))),
      );

      if !source_top_level_definition
        && !has_marked_args
        && !has_body_fn_hint
        && recur_param_types
          .iter()
          .any(|parameter| type_inference::has_inferred_empty_slot(parameter))
      {
        let parameters = recursive_inputs::solve(
          args,
          &param_symbols,
          &recur_param_types,
          PreprocessContext::new(&body_defs, &mut body_types, ctx.file_ns, ctx.check_warnings, ctx.call_stack),
        )?;
        for (symbol, annotation) in param_symbols.iter().zip(&parameters) {
          body_types.bind_parameter(symbol.clone(), annotation.clone());
        }
        for parameter in &mut zs {
          if let Calcit::Local(local) = parameter
            && let Some(annotation) = body_types.get(&local.sym)
          {
            local.type_info = annotation.clone();
          }
        }
        let mut forms = xs.to_vec();
        forms[2] = Calcit::from(zs.clone());
        xs = FingerVec::from(forms);
        if let Some(signature) = effective_fn_schema.as_ref() {
          let mut inferred = signature.as_ref().clone();
          inferred.arg_types.clone_from(&parameters);
          effective_fn_schema = Some(Arc::new(inferred));
        }
        recur_param_types = parameters;
      }
      // A `recur` in this body is an argument list for these parameters (#2733).
      body_types
        .set_recur_parameters((!has_marked_args && !matches!(head, CalcitSyntax::Defmacro)).then_some(recur_param_types.as_slice()));
      // Only the definition's own parameters, not those of a nested `fn`,
      // collect call-site evidence for its `E_BROAD_TYPE` notes.
      if info.at_ns.as_ref() == ctx.file_ns && info.at_def.as_ref() == def_name.as_ref() {
        body_types.mark_defn_parameters(&param_symbols);
      }
      let mut proof_bindings = proof_provenance::BindingScope::new();
      for parameter in &zs {
        proof_bindings.bind(parameter, None, &body_types);
      }
      // Proven collection members are independent input evidence. Inferred
      // placeholders (e.g. heterogeneous pair slots or loop inputs) are not
      // declarations of Dynamic and must not acquire an explicit-open mark.
      let declared_contract = has_body_fn_hint || has_contextual_contract || matches!(def_schema.as_ref(), CalcitTypeAnnotation::Fn(_));
      let mut explicit_open_bindings = explicit_open::ExplicitOpenScope::new();
      for parameter in &zs {
        let open = declared_contract && matches!(parameter, Calcit::Local(local) if contains_dynamic_type(local.type_info.as_ref()));
        explicit_open_bindings.bind(parameter, open);
      }

      let initial_body_types = borrows_capture_refinements.then(|| body_types.clone());
      let initial_forms = borrows_capture_refinements.then(|| xs.clone());
      let initial_processed_body = borrows_capture_refinements.then(|| processed_body.clone());
      let initial_warnings = ctx.check_warnings.borrow().len();
      let initial_advisories = advisories_len();
      let initial_expressions = SOURCE_EXPRESSION_TRACE.with(|trace| trace.borrow().as_ref().map(|trace| trace.expressions.len()));
      let initial_usages = RESOLVED_SOURCE_USAGE_TRACE.with(|trace| trace.borrow().as_ref().map(Vec::len));
      let initial_proof_errors =
        PROOF_ERROR_COLLECTOR.with(|collector| collector.borrow().as_ref().map(|collector| collector.errors.len()));
      let initial_rewrites = post_lowering::Scope::checkpoint();

      // The declared result is what the last body form is expected to produce
      // (#2637, #2733).
      let tail_result = effective_fn_schema
        .as_ref()
        .filter(|signature| !signature.is_async_invocation())
        .map(|signature| {
          let local = resolve_local_type_refs_for_body(signature.return_type.clone(), &body_types);
          tail_context::Expected {
            annotation: resolve_namespace_type_refs_for_body(local, ctx.file_ns),
            position: "return value".into(),
            location: ctx.call_location.clone().or_else(|| Some(definition_location.clone())),
            callback: None,
          }
        });
      // A callback whose own contract leaves the result to inference takes
      // the result its caller is expected to produce (#2733).
      let tail_result = match (tail_result, offered_return) {
        (Some(expected), Some(offered)) if infer_contextual_callback && expected.annotation.contains_type_var() => {
          Some(tail_context::Expected {
            annotation: offered,
            position: "callback result".into(),
            ..expected
          })
        }
        (tail_result, _) => tail_result,
      };
      // The returned form is the last one that is not a function hint.
      let tail_index = args
        .iter()
        .enumerate()
        .skip(2)
        .filter(|(_, form)| !is_source_hint_form(form))
        .map(|(index, _)| index)
        .last();
      let mut body_position = 0;
      let declaring_ns = ctx.file_ns;
      let retain_fn_hint = |source: &Calcit, form: Calcit| {
        if body_fn_hint_source.as_ref() == Some(source)
          && let Some(signature) = effective_fn_schema.as_ref()
          && let Calcit::List(items) = &form
        {
          checked_function_hint(items.to_vec(), signature.clone(), false, declaring_ns, ctx.scope_types)
        } else {
          form
        }
      };

      args.traverse_result::<CalcitErr>(&mut |a| {
        let index = body_position;
        body_position += 1;
        if to_skip > 0 {
          to_skip -= 1;
          return Ok(());
        }
        let _tail = tail_context::TailScope::offer(if Some(index) == tail_index { tail_result.clone() } else { None });
        let form = retain_fn_hint(
          a,
          preprocess_expr(a, &body_defs, &mut body_types, ctx.file_ns, ctx.check_warnings, ctx.call_stack)?,
        );
        condition_evidence::establish_normal_exit(&form, &mut body_types);
        processed_body.push(form.clone());
        xs = xs.push_right(form);
        Ok(())
      })?;

      if let Some(mut initial_scope) = initial_body_types
        && has_assignable_refinements(&initial_scope)
        && processed_body.iter().any(body_contains_recur)
        && processed_body
          .iter()
          .any(|form| !condition_evidence::preserves_locals(form, &initial_scope))
      {
        // A tail transfer re-enters earlier forms after effects from the
        // previous iteration. Recheck source without entry-only facts, reusing
        // retained macro expansions so evaluation and source identities survive.
        // Dependencies compiled on demand remain cached. Keep their diagnostics,
        // but discard this body's warnings and evidence along with its first pass.
        let mut warning_index = 0;
        ctx.check_warnings.borrow_mut().retain(|warning| {
          let location = warning.location();
          let retain = warning_index < initial_warnings || location.ns != info.at_ns || location.def != info.at_def;
          warning_index += 1;
          retain
        });
        rollback_body_advisories(initial_advisories, info.at_ns.as_ref(), info.at_def.as_ref());
        if let Some(len) = initial_expressions {
          SOURCE_EXPRESSION_TRACE.with(|trace| {
            if let Some(trace) = trace.borrow_mut().as_mut() {
              trace.expressions.truncate(len);
            }
          });
        }
        if let Some(len) = initial_usages {
          RESOLVED_SOURCE_USAGE_TRACE.with(|trace| {
            if let Some(trace) = trace.borrow_mut().as_mut() {
              trace.truncate(len);
            }
          });
        }
        if let Some(len) = initial_proof_errors {
          PROOF_ERROR_COLLECTOR.with(|collector| {
            if let Some(collector) = collector.borrow_mut().as_mut() {
              collector.errors.truncate(len);
            }
          });
        }
        post_lowering::Scope::rollback(initial_rewrites);
        invalidate_assignable_refinements(&mut initial_scope);
        body_types = initial_scope;
        xs = initial_forms.expect("borrowed capture scope retains its function header");
        processed_body = initial_processed_body.expect("borrowed capture scope retains its schema hint");
        source_replay::Scope::rewind_function();
        let replayed_from = ctx.check_warnings.borrow().len();
        let replay_result = (|| -> Result<(), CalcitErr> {
          for (index, source) in args.iter().enumerate().skip(2) {
            let _tail = tail_context::TailScope::offer(if Some(index) == tail_index { tail_result.clone() } else { None });
            let form = retain_fn_hint(
              source,
              preprocess_expr(source, &body_defs, &mut body_types, ctx.file_ns, ctx.check_warnings, ctx.call_stack)?,
            );
            condition_evidence::establish_normal_exit(&form, &mut body_types);
            processed_body.push(form.clone());
            xs = xs.push_right(form);
          }
          Ok(())
        })();
        discard_duplicate_replay_warnings(&mut ctx.check_warnings.borrow_mut(), initial_warnings, replayed_from);
        replay_result?;
      }

      if infer_helper_schema {
        let inferred = type_inference::infer_unhinted_callback_signature(&xs.clone().into(), &body_types)
          .filter(inferred_helper_contract_is_closed)
          .filter(|_| !helper_body_has_recursive_edge(&Calcit::from(processed_body.clone())));
        if let Some(CalcitTypeAnnotation::Fn(signature)) = inferred.as_deref() {
          effective_fn_schema = Some(signature.clone());
          let hint = Calcit::from(vec![
            Calcit::Syntax(CalcitSyntax::HintFn, Arc::from(ctx.file_ns)),
            signature.to_schema_calcit(),
          ]);
          let mut forms = xs.to_vec();
          forms.insert(3, hint.clone());
          xs = FingerVec::from(forms);
          processed_body.insert(0, hint);
        } else {
          // Compatibility mode retains its previous open contract, while
          // strict mode still rejects an unproved boundary.
          CURRENT_FN_FEATURES.with(|cell| (*cell.borrow_mut()).clone_from(&prev_features));
          reject_strict_whole_dynamic_public_schema(
            head,
            ctx.file_ns,
            def_name.as_ref(),
            &def_schema,
            false,
            ctx.call_stack,
            Some(definition_location.clone()),
          )?;
        }
      }

      // Check function return type if declared
      // Extract return type hint from processed body (after preprocessing)
      let mut detected_return_type = detect_return_type_hint_from_processed_body(&processed_body);
      if let Some(CalcitTypeAnnotation::Fn(signature)) = processed_body
        .iter()
        .find_map(|form| CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form_in_scope(form, &lexical_generics))
        .as_deref()
      {
        detected_return_type = signature.return_type.clone();
      }
      if (strict_generated_by_macro || infer_contextual_callback)
        && matches!(detected_return_type.as_ref(), CalcitTypeAnnotation::Dynamic)
        && let Some(body) = processed_body
          .iter()
          .rev()
          .find(|form| !crate::builtins::syntax::is_function_metadata_hint(form))
        && let Some(inferred) = if type_inference::expression_definitely_diverges(body) {
          Some(crate::calcit::type_annotation::NEVER_TYPE.clone())
        } else if !has_marked_args {
          type_inference::infer_function_exit_type(body, &body_types, &recur_param_types)
        } else {
          resolve_type_value(body, &body_types)
        }
        && !matches!(inferred.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::DynFn)
      {
        detected_return_type = inferred;
      }
      if infer_contextual_callback
        && matches!(
          detected_return_type.as_ref(),
          CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Dynamic
        )
        && let Some(expected_return) = expected_fn_schema.as_ref().map(|schema| &schema.return_type)
        && matches!(
          CalcitTypeAnnotation::expand_schema_alias(expected_return).as_ref(),
          CalcitTypeAnnotation::Tuple(_)
        )
        && let Some(body) = processed_body
          .iter()
          .rev()
          .find(|form| !crate::builtins::syntax::is_function_metadata_hint(form))
        && let Some(tuple_return) = type_checking::body_tail_tuple_evidence(body, expected_return, &body_types)
      {
        detected_return_type = tuple_return;
      }
      // Without the hint the context's open result would be inferred from the
      // body; the hint only repeats it when that inference already agrees.
      if let Some((written_return, location)) = redundant_hint_pending
        && !has_marked_args
        && let Some(body) = processed_body
          .iter()
          .rev()
          .find(|form| !crate::builtins::syntax::is_function_metadata_hint(form))
        && !type_inference::expression_definitely_diverges(body)
        && let Some(inferred) = type_inference::infer_function_exit_type(body, &body_types, &recur_param_types)
        && redundant_hint::same_result(&written_return, &inferred, ctx.file_ns)
      {
        redundant_hint::record(&location);
      }
      let open_contextual_output = if infer_contextual_callback {
        expected_fn_schema.as_ref().and_then(|expected| {
          let mut input_types = expected.arg_types.clone();
          input_types.extend(expected.rest_type.iter().cloned());
          let input_variables = crate::calcit::type_annotation::free_type_variable_names(&input_types);
          let return_variables = crate::calcit::type_annotation::free_type_variable_names(std::slice::from_ref(&expected.return_type));
          let open_binders = return_variables
            .into_iter()
            .filter(|name| expected_callee_owned_generics.contains(name) && !input_variables.contains(name))
            .map(|name| (name, calcit::DYNAMIC_TYPE.clone()))
            .collect::<HashMap<_, _>>();
          (!open_binders.is_empty()).then(|| expected.return_type.substitute_free_type_vars(&open_binders))
        })
      } else {
        None
      };
      let mut generated_fn_schema =
        if matches!(def_schema.as_ref(), CalcitTypeAnnotation::Dynamic) && (strict_generated_by_macro || infer_contextual_callback) {
          effective_fn_schema.as_ref().map(|schema| {
            let mut schema = schema.as_ref().to_owned();
            // An unresolved output slot is not evidence of a concrete result.
            // Keep explicit open returns instead of leaking temporary variables
            // into the generated callable contract.
            // Keep a zero-argument captured lexical binder rigid when it is not
            // owned by the callee. For callee-owned output slots, retain the
            // callback's independently inferred result so the enclosing call
            // can compare sibling callbacks and ordinary arguments.
            let return_is_output_only = open_contextual_output.is_none()
              && infer_contextual_callback
              && expected_fn_schema.as_ref().is_some_and(|expected| {
                expected.arg_types.is_empty() && expected.rest_type.is_none() && schema.return_type.contains_type_var()
              });
            if !return_is_output_only
              && (!check_contextual_return || matches!(schema.return_type.as_ref(), CalcitTypeAnnotation::Dynamic))
              && (!matches!(detected_return_type.as_ref(), CalcitTypeAnnotation::Dynamic) || schema.return_type.contains_type_var())
            {
              schema.return_type = detected_return_type.clone();
            }
            if strict_generated_by_macro && let Some(parent) = prev_features.as_ref() {
              // Only lexical capabilities such as `:js-ffi` are inherited. The
              // effect features `:state` / `:io` of an unannotated lambda belong
              // to the enclosing definition; putting them on the lambda's type
              // would reject it from callback slots that do not run effects (#2726).
              schema.features = Arc::new(
                schema
                  .features
                  .iter()
                  .chain(
                    parent
                      .iter()
                      .filter(|feature| !matches!(feature.ref_str(), "state" | "io" | crate::calcit::PASS_EFFECTS_FEATURE)),
                  )
                  .cloned()
                  .collect(),
              );
            }
            Arc::new(schema)
          })
        } else {
          None
        };
      let captures_pass_callback = !source_top_level_definition
        && matches!(head, CalcitSyntax::Defn)
        && captures_pass_binding(&zs, &processed_body, ctx.scope_types, ctx.file_ns);
      if captures_pass_callback {
        let pass_tag = EdnTag::from(crate::calcit::PASS_EFFECTS_FEATURE);
        let with_pass_feature = |signature: &CalcitFnTypeAnnotation| {
          let mut updated = signature.clone();
          let mut features = updated.features.as_ref().clone();
          features.insert(pass_tag.clone());
          updated.features = Arc::new(features);
          Arc::new(updated)
        };
        let mut updated_existing_hint = false;
        let update_typed_hint = |form: &mut Calcit, updated_flag: &mut bool| {
          if let Calcit::List(items) = form
            && let CalcitCallKind::TypedFnHint(signature, generated) = items.call_kind()
          {
            *updated_flag = true;
            let updated = with_pass_feature(signature);
            *form = checked_function_hint(
              vec![
                Calcit::Syntax(CalcitSyntax::HintFn, Arc::from(ctx.file_ns)),
                updated.to_schema_calcit(),
              ],
              updated,
              *generated,
              ctx.file_ns,
              ctx.scope_types,
            );
          }
        };
        for form in &mut processed_body {
          update_typed_hint(form, &mut updated_existing_hint);
        }
        let mut updated_xs = vec![];
        for form in xs.iter() {
          let mut next = form.clone();
          update_typed_hint(&mut next, &mut updated_existing_hint);
          updated_xs.push(next);
        }
        xs = FingerVec::from(updated_xs);
        if let Some(signature) = effective_fn_schema.as_ref() {
          effective_fn_schema = Some(with_pass_feature(signature));
        }
        if let Some(schema) = generated_fn_schema.as_ref() {
          generated_fn_schema = Some(with_pass_feature(schema));
        } else if !updated_existing_hint {
          let param_list = CalcitList::from(zs.as_slice());
          let shape = analyze_def_schema_param_shape(&param_list);
          let fixed_count = shape.required + shape.optional;
          let arg_types = vec![calcit::DYNAMIC_TYPE.clone(); fixed_count];
          let rest_type = shape.has_rest.then(|| calcit::DYNAMIC_TYPE.clone());
          let runtime_arity = (shape.optional > 0 && shape.errors.is_empty()).then_some(calcit::ProcArity {
            min: shape.required,
            max: (!shape.has_rest).then_some(fixed_count),
          });
          let mut features = HashSet::new();
          features.insert(pass_tag);
          generated_fn_schema = Some(Arc::new(CalcitFnTypeAnnotation {
            open_reason: Default::default(),
            cases: Default::default(),
            guard: None,
            runtime_arity,
            generics: Arc::new(vec![]),
            where_bounds: Arc::new(vec![]),
            arg_types,
            return_type: detected_return_type.clone(),
            fn_kind: SchemaKind::Fn,
            rest_type,
            features: Arc::new(features),
          }));
        }
      }
      if let Some(fn_annot) = generated_fn_schema.as_ref() {
        let schema_hint = checked_function_hint(
          vec![
            Calcit::Syntax(CalcitSyntax::HintFn, Arc::from(ctx.file_ns)),
            fn_annot.to_schema_calcit(),
          ],
          fn_annot.clone(),
          true,
          ctx.file_ns,
          ctx.scope_types,
        );
        processed_body.push(schema_hint.clone());
        xs = xs.push_right(schema_hint);
      }
      let return_type_hint = if let Some(fn_annot) = generated_fn_schema.as_ref() {
        fn_annot.return_type.clone()
      } else if matches!(detected_return_type.as_ref(), CalcitTypeAnnotation::Dynamic) {
        effective_fn_schema
          .as_ref()
          .map(|schema| schema.return_type.clone())
          .unwrap_or_else(|| detected_return_type.clone())
      } else {
        detected_return_type.clone()
      };
      // Keep independently inferred callable metadata, but diagnose a definite
      // contextual shape contradiction at the callback's actual return. Empty
      // seed slots are provisional inference, not declared output restrictions.
      let checked_return_type = if let Some(open_return) = open_contextual_output {
        // Keep the callback contract's known structure and captured variables,
        // opening only output binders owned by the callee.
        open_return
      } else if check_contextual_return && !has_body_fn_hint {
        contextual_return_constraint
          .filter(|expected| {
            !type_inference::has_inferred_empty_slot(expected) && !matches!(expected.as_ref(), CalcitTypeAnnotation::Dynamic)
          })
          .unwrap_or_else(|| return_type_hint.clone())
      } else {
        contextual_return_constraint
          .filter(|expected| {
            if type_inference::has_inferred_empty_slot(expected)
              || matches!(
                detected_return_type.as_ref(),
                CalcitTypeAnnotation::Never
                  | CalcitTypeAnnotation::Dynamic
                  | CalcitTypeAnnotation::DynFn
                  | CalcitTypeAnnotation::Syntax(_)
              )
            {
              return false;
            }
            if matches!(expected.as_ref(), CalcitTypeAnnotation::TypeVar(_))
              && matches!(detected_return_type.as_ref(), CalcitTypeAnnotation::TypeVar(_))
            {
              let actual = detected_return_type.clone();
              let returned_input_binder = expected_fn_schema.as_ref().is_some_and(|signature| {
                signature.arg_types.iter().chain(signature.rest_type.iter()).any(|input| {
                  body_types
                    .call_type_proof(&[], std::slice::from_ref(input), std::slice::from_ref(&actual))
                    .prove(&actual, input)
                    .is_proven()
                })
              });
              // A returned input can infer a callee-owned output slot, but
              // cannot replace an already established caller result binder.
              // Both captured and parameter binders retain their identities.
              if returned_input_binder
                && matches!(expected.as_ref(), CalcitTypeAnnotation::TypeVar(name)
                  if expected_callee_owned_generics.contains(name))
              {
                return false;
              }
              return !body_types
                .call_type_proof(&[], std::slice::from_ref(expected), std::slice::from_ref(&actual))
                .prove(&actual, expected)
                .is_proven();
            }
            !return_type_hint.is_compatible_with(expected)
          })
          .unwrap_or_else(|| return_type_hint.clone())
      };
      if matches!(head, CalcitSyntax::Defmacro) {
        super::macro_purity::check_defmacro_body(
          ctx.file_ns,
          def_name.as_ref(),
          &processed_body,
          ctx.call_stack,
          &definition_location,
        )?;
      }
      if !matches!(head, CalcitSyntax::DefWasmImport) {
        if let Some(returned_expr) = processed_body.last() {
          reject_strict_bare_enum_constructor_value(
            returned_expr,
            &return_type_hint,
            &body_types,
            ctx.file_ns,
            def_name.as_ref(),
            ctx.call_stack,
            ctx.call_location.clone().or_else(|| Some(definition_location.clone())),
          )?;
        }
        // A declared `-> Dynamic` return admits explicit `nil` joins (`if cond val nil`),
        // while 2-arg `if` (`MissingElse -> &unit`) and unannotated lambdas are rejected.
        let explicit_dynamic_return = matches!(
          CalcitTypeAnnotation::expand_value_type_aliases(&return_type_hint).as_ref(),
          CalcitTypeAnnotation::Dynamic
        ) && (has_body_fn_hint || (source_top_level_definition && effective_fn_schema.is_some()));
        check_function_return_nil_branch(
          &processed_body,
          return_type_hint.as_ref(),
          explicit_dynamic_return,
          &body_types,
          ctx.file_ns,
          ctx.call_stack,
          Some(&definition_location),
        )?;
        reject_strict_nil_for_unit_return(
          &processed_body,
          &return_type_hint,
          &body_types,
          ctx.file_ns,
          def_name.as_ref(),
          ctx.call_stack,
          ctx.call_location.clone().or_else(|| Some(definition_location.clone())),
        )?;
        check_function_return_type(
          &processed_body,
          &checked_return_type,
          effective_fn_schema
            .as_ref()
            .is_some_and(|signature| signature.is_async_invocation()),
          &body_types,
          (!has_marked_args && !matches!(head, CalcitSyntax::Defmacro)).then_some(recur_param_types.as_slice()),
          CallTypeCheckInfo {
            file_ns: ctx.file_ns,
            def_name: def_name.as_ref(),
            // A macro may place a caller-written expression in the generated
            // return position; its proof debt belongs to that caller source,
            // not to the template that produced the function head.
            call_location: processed_body
              .iter()
              .rev()
              .find(|form| !crate::builtins::syntax::is_function_metadata_hint(form))
              .and_then(Calcit::get_location)
              .and_then(|returned| find_macro_location_in_def(ctx.call_stack, &returned.ns, &returned.def))
              .or_else(|| find_preferred_macro_location(ctx.call_stack).filter(|location| location.def.as_ref() != GENERATED_DEF))
              .or_else(|| ctx.call_location.clone())
              .or_else(|| {
                ctx
                  .call_stack
                  .0
                  .first()
                  .map(|frame| NodeLocation::new(frame.ns.to_owned(), frame.def.to_owned(), Arc::new(vec![])))
              })
              .or_else(|| Some(definition_location.clone())),
          },
          ctx.check_warnings,
        )
        .map_err(|mut error| {
          error.stack = ctx.call_stack.clone();
          error
        })?;

        if let Some(base_signature) = verify_cases_schema.as_ref() {
          verify_defn_cases(
            base_signature,
            effective_fn_schema
              .as_ref()
              .is_some_and(|signature| signature.is_async_invocation()),
            tail_result.as_ref(),
            def_name.as_ref(),
            info,
            args,
            &zs,
            &param_symbols,
            &body_defs,
            has_marked_args,
            tail_index,
            &definition_location,
            ctx,
          )?;
        }

        // `recur` must stay in tail position everywhere, calcit.core included.
        check_recur_tail_position(&processed_body, ctx.file_ns, def_name.as_ref(), ctx.check_warnings);
        // Check recur calls against the function's declared parameter types.
        // Skip checking for:
        // 1. Functions with marked args (& or ?) - complex arity rules
        // 2. calcit.core functions - external library, should be fixed separately
        let is_core_ns = ctx.file_ns == calcit::CORE_NS;
        if !has_marked_args && !is_core_ns {
          let expected_arity = param_symbols.len();
          // Macro transfers carry source syntax and start a fresh generic
          // instantiation. Their inputs are checked by the macro evaluator,
          // including retained retries; keep the lexical arity check here.
          let expected_types = if matches!(head, CalcitSyntax::Defmacro) {
            &[][..]
          } else {
            recur_param_types.as_slice()
          };
          for body_expr in &processed_body {
            check_recur_args_in_expr(
              body_expr,
              expected_arity,
              expected_types,
              &body_types,
              ctx.file_ns,
              def_name.as_ref(),
              ctx.check_warnings,
            );
          }
        }
      }

      // Restore previous function features
      drop(feature_scope);

      let mut forms = xs.to_vec();
      if source_top_level_definition && matches!(head, CalcitSyntax::Defn) && !has_marked_args && args.len() > 2 {
        let body_index = forms.len() - 1 - usize::from(generated_fn_schema.is_some());
        let mut lowered_calls = vec![];
        if let Some(lowered) = lower_direct_self_tail_call(&forms[body_index], ctx.file_ns, def_name, &mut lowered_calls) {
          forms[body_index] = lowered;
          // The self-calls were still compiling when their arguments were seen,
          // so check the lowered `recur` calls against the parameter types now.
          if ctx.file_ns != calcit::CORE_NS {
            for call in &lowered_calls {
              check_recur_args_in_expr(
                call,
                param_symbols.len(),
                &recur_param_types,
                &body_types,
                ctx.file_ns,
                def_name.as_ref(),
                ctx.check_warnings,
              );
            }
          }
        }
      }
      Ok(Calcit::from(forms))
    }
    (Some(a), Some(b)) => Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Syntax,
        format!("defn/defmacro expected name and args: {a} {b}"),
        ctx.call_stack,
        a.get_location().or_else(|| b.get_location()),
      )
      .with_code("E_DEFN_HEADER"),
    ),
    (a, b) => {
      let loc = a
        .and_then(|node| node.get_location())
        .or_else(|| b.and_then(|node| node.get_location()));
      Err(
        CalcitErr::use_msg_stack_location(
          CalcitErrKind::Syntax,
          format!("defn or defmacro expected name and args, got: {a:?} {b:?}",),
          ctx.call_stack,
          loc,
        )
        .with_code("E_DEFN_HEADER"),
      )
    }
  }
}

pub(super) fn has_valid_wasm_import_body(args: &CalcitList) -> bool {
  matches!(
    (args.get(2), args.get(3), args.get(4)),
    (Some(Calcit::Str(_)), Some(Calcit::Str(_)), None)
  )
}

// warn if this symbol is used
pub(super) fn check_symbol(sym: &str, args: &CalcitList, location: NodeLocation, check_warnings: &RefCell<Vec<LocatedWarning>>) {
  if is_proc_name(sym) || CalcitSyntax::is_valid(sym) || program::has_def_code(calcit::CORE_NS, sym) {
    gen_check_warning_with_location_code(
      format!("[Error] local binding `{sym}` shadowed `calcit.core/{sym}`, with {args}"),
      "E_SHADOWED_CORE_NAME",
      location,
      check_warnings,
    );
  }
}
