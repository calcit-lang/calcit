//! Implicit nil-branch detection and value-position policy checks (#1554).

use super::super::*;

/// How a value-position branch silently produces nil (#1554).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum ImplicitNilBranch {
  /// `if` / `when` / `case` without a final branch.
  /// `nested_list_head_cond` is true when the condition is itself a nested list call
  /// whose head is a list (e.g. `((or a b) None)`), a common symptom of extra Cirru
  /// indentation merging the condition and then-branch into one expression.
  MissingElse { nested_list_head_cond: bool },
  /// One branch is `nil` while the other carries a concrete value.
  NilJoin,
}

fn is_nested_list_head_condition(cond_expr: Option<&Calcit>) -> bool {
  matches!(
    cond_expr,
    Some(Calcit::List(cond_items)) if matches!(cond_items.first(), Some(Calcit::List(_)))
  )
}

/// Choose the stricter implicit-nil branch candidate, preferring `MissingElse` over `NilJoin`.
fn prefer_implicit_nil_branch(
  current: Option<(ImplicitNilBranch, Option<NodeLocation>)>,
  candidate: Option<(ImplicitNilBranch, Option<NodeLocation>)>,
) -> Option<(ImplicitNilBranch, Option<NodeLocation>)> {
  match (current, candidate) {
    (Some(existing @ (ImplicitNilBranch::MissingElse { .. }, _)), _) => Some(existing),
    (_, Some(next @ (ImplicitNilBranch::MissingElse { .. }, _))) => Some(next),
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
pub(in super::super) fn find_implicit_nil_branch(
  value: &Calcit,
  scope_types: &ScopeTypes,
) -> Option<(ImplicitNilBranch, Option<NodeLocation>)> {
  let Calcit::List(items) = value else {
    return None;
  };
  match items.first() {
    Some(Calcit::Syntax(CalcitSyntax::If, _)) => {
      let nested_list_head_cond = is_nested_list_head_condition(items.get(1));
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
            ImplicitNilBranch::MissingElse { .. } => Some((kind, inner_location)),
            // An outer 2-arg `if` yields `&unit` when false even if its taken
            // branch is a nil join, so report the outer missing-else branch.
            ImplicitNilBranch::NilJoin => Some((ImplicitNilBranch::MissingElse { nested_list_head_cond }, location())),
          };
        }
        // Any 2-arg `if` whose taken branch is not proven `Unit` / `Never` /
        // diverging / tail `recur` can mix `&unit` with another value (even
        // when the taken branch type is unresolved, e.g. `(if inner 1 :other)`).
        return (!branch_definitely_unit_or_control(true_expr, scope_types))
          .then(|| (ImplicitNilBranch::MissingElse { nested_list_head_cond }, location()));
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
                | CalcitTypeAnnotation::Nullable(_)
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

/// A nil branch in project source that the caller can edit, as reported by
/// `check_value_position_nil_branch`.
/// `fallback_location` is the enclosing source form, used when every part of
/// the branch is a literal without a coordinate of its own.
pub(in super::super) fn reported_implicit_nil_branch(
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
/// `AllowNilJoinOnly` lets declared `Nullable` (`JsNullish<T>`) slots bridge
/// an explicit `if cond val nil` while still rejecting else-less `if`/`when`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum NilBranchPolicy {
  /// Reject both else-less `if`/`when` (`Unit`) and `nil`-joined branches.
  RejectAll,
  /// Allow `if cond val nil` (whose absent exit is `nil`), while still rejecting
  /// else-less `if`/`when` (whose absent exit is `&unit`, not `nil`).
  AllowNilJoinOnly,
}

/// Enforce value-position nil-branch rules on a function body return expression.
/// Explicit `-> Dynamic` returns still allow explicit `nil` joins (`if cond val nil`)
/// via `AllowNilJoinOnly`, while rejecting 2-arg `if` (`MissingElse -> &unit`).
pub(in super::super) fn check_function_return_nil_branch(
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
    CalcitTypeAnnotation::Nil | CalcitTypeAnnotation::Nullable(_)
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

/// Strict checking reports `E_NIL_LITERAL_FORBIDDEN`; internal compatibility/analysis
/// modes (`strict_types_enabled() == false`) only note `W_NIL_TYPE_DEBT`.
pub(in super::super) fn check_value_position_nil_branch(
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
    ImplicitNilBranch::MissingElse { .. } => {
      if matches!(policy, NilBranchPolicy::AllowNilJoinOnly) {
        "an `if` / `when` without an else (got 2 arguments; `if` expects 3: `if <cond> <then> <else>`) yields `&unit` (not `nil`) when its condition is false"
      } else {
        "an `if` / `when` without an else (got 2 arguments; `if` expects 3: `if <cond> <then> <else>`) yields Unit when its condition is false"
      }
    }
    ImplicitNilBranch::NilJoin => "one branch is `nil` while another carries a value",
  };
  let nesting_hint = if matches!(
    kind,
    ImplicitNilBranch::MissingElse {
      nested_list_head_cond: true
    }
  ) {
    " Hint: the condition is a nested list call `((...) ...)`, which in Cirru is often caused by extra indentation (e.g. 4 spaces instead of 2) merging the condition and then-branch into one expression."
  } else {
    ""
  };
  let guidance = if matches!(policy, NilBranchPolicy::AllowNilJoinOnly) {
    "Use `if cond val nil` at a `JsNullish` boundary, return `Option :some value` / `Option :none`, or add an explicit else value; keep the form in statement position if its result is unused"
  } else {
    "Return `Option :some value` / `Option :none`, or add an explicit else value; keep the form in statement position if its result is unused"
  };
  let message = format!("{reason}, and it is used as a value ({context}) in {file_ns}. {guidance}{nesting_hint}");
  if strict_types_enabled() {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      message,
      "E_NIL_LITERAL_FORBIDDEN",
      call_stack,
      Some(location),
    ));
  }
  push_advisory(LocatedWarning::new_with_detail(
    format!("[Warn] {message}"),
    location,
    Some("W_NIL_TYPE_DEBT".to_owned()),
    None,
  ));
  Ok(())
}
