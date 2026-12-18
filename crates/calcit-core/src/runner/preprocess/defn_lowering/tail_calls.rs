//! Direct self-tail-call lowering and `recur` tail-position/argument verification.

use super::super::*;

/// Rewrite a proven direct self-call only where its result is returned by the
/// current function. Resolved imports exclude local shadowing and indirect calls.
/// Every `recur` call it creates is pushed to `lowered_calls`, since those
/// calls never went through the source-level `recur` checks.
pub(in super::super) fn lower_direct_self_tail_call(
  expr: &Calcit,
  ns: &str,
  def: &str,
  lowered_calls: &mut Vec<Calcit>,
) -> Option<Calcit> {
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

pub(in super::super) fn lower_self_tail_match_branch(
  branch: &Calcit,
  ns: &str,
  def: &str,
  lowered_calls: &mut Vec<Calcit>,
) -> Option<Calcit> {
  let Calcit::List(pair) = branch else { return None };
  let body = pair.get(1)?;
  let lowered = lower_direct_self_tail_call(body, ns, def, lowered_calls)?;
  let mut forms = pair.to_vec();
  forms[1] = lowered;
  Some(Calcit::from(forms))
}

/// Verify tail-position placement and parameter arity/types for `recur` calls in a definition body.
#[allow(clippy::too_many_arguments)]
pub(super) fn check_defn_recur_calls(
  head: &CalcitSyntax,
  processed_body: &[Calcit],
  has_marked_args: bool,
  param_count: usize,
  recur_param_types: &[Arc<CalcitTypeAnnotation>],
  body_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  // `recur` must stay in tail position everywhere, calcit.core included.
  check_recur_tail_position(processed_body, file_ns, def_name, check_warnings);
  // Check recur calls against the function's declared parameter types.
  // Skip checking for:
  // 1. Functions with marked args (& or ?) - complex arity rules
  // 2. calcit.core functions - external library, should be fixed separately
  let is_core_ns = file_ns == calcit::CORE_NS;
  if !has_marked_args && !is_core_ns {
    // Macro transfers carry source syntax and start a fresh generic
    // instantiation. Their inputs are checked by the macro evaluator,
    // including retained retries; keep the lexical arity check here.
    let expected_types = if matches!(head, CalcitSyntax::Defmacro) {
      &[][..]
    } else {
      recur_param_types
    };
    for body_expr in processed_body {
      check_recur_args_in_expr(
        body_expr,
        param_count,
        expected_types,
        body_types,
        file_ns,
        def_name,
        check_warnings,
      );
    }
  }
}

/// Lower proven direct self-tail-calls in a top-level `defn` and type-check the resulting `recur` calls.
#[allow(clippy::too_many_arguments)]
pub(super) fn lower_self_tail_calls_in_defn(
  forms: &mut [Calcit],
  has_generated_fn_schema: bool,
  param_count: usize,
  recur_param_types: &[Arc<CalcitTypeAnnotation>],
  body_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  let body_index = forms.len() - 1 - usize::from(has_generated_fn_schema);
  let mut lowered_calls = vec![];
  if let Some(lowered) = lower_direct_self_tail_call(&forms[body_index], file_ns, def_name, &mut lowered_calls) {
    forms[body_index] = lowered;
    // The self-calls were still compiling when their arguments were seen,
    // so check the lowered `recur` calls against the parameter types now.
    if file_ns != calcit::CORE_NS {
      for call in &lowered_calls {
        check_recur_args_in_expr(call, param_count, recur_param_types, body_types, file_ns, def_name, check_warnings);
      }
    }
  }
}
