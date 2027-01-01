//! Control-flow preprocessing (`if`, type-guard narrowing, and `match` forms).

mod if_form;
mod match_form;
mod match_lowering;
mod narrowing;
mod nested_match;
#[cfg(test)]
mod tests;

use super::*;

pub(super) use if_form::preprocess_if;
#[cfg(test)]
pub(super) use match_form::{build_indexed_match_table, resolve_enum_type_for_match};
pub(super) use match_form::{preprocess_match, process_match};
pub(in crate::runner) use narrowing::static_type_predicate_truth;
pub(super) use narrowing::{extract_predicate_bindings, extract_predicate_bindings_with_literal_equality, kind_predicate_refinement};

// Traditional rule for processing argument expressions in order.
pub fn preprocess_each_items(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  let mut xs: FingerVec<Calcit> = FingerVec::from(&[Calcit::Syntax(head.to_owned(), Arc::from(head_ns))]);
  args.traverse_result::<CalcitErr>(&mut |a| {
    let form = preprocess_expr(a, ctx.scope_defs, ctx.scope_types, ctx.file_ns, ctx.check_warnings, ctx.call_stack)?;
    xs = xs.push_right(form);
    Ok(())
  })?;
  Ok(Calcit::List(Arc::new(xs.into())))
}

/// Carry invalidated read evidence out of nested evaluation scopes, without
/// exporting branch refinements or a shadowing let binding to its parent.
pub(super) fn propagate_scope_widening(parent: &mut ScopeTypes, after: &ScopeTypes, refinements: &ScopeTypes, shadowed: Option<&str>) {
  let widened: Vec<_> = parent
    .iter()
    .filter_map(|(name, current)| {
      if shadowed == Some(name.as_ref()) {
        return None;
      }
      let before = refinements.get(name).unwrap_or(current);
      let after = after.get(name)?;
      if matches!(current.as_ref(), CalcitTypeAnnotation::BufList(inner) if matches!(inner.as_ref(), CalcitTypeAnnotation::Never))
        && matches!(after.as_ref(), CalcitTypeAnnotation::BufList(inner) if !matches!(inner.as_ref(), CalcitTypeAnnotation::Never))
      {
        return Some((name.clone(), after.clone()));
      }
      if matches!(current.as_ref(), CalcitTypeAnnotation::BufList(_)) && matches!(after.as_ref(), CalcitTypeAnnotation::BufList(_)) {
        return None;
      }
      (after != before && !after.is_proven_for(before)).then(|| {
        (
          name.clone(),
          type_inference::join_return_types(current.clone(), after.clone()).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone()),
        )
      })
    })
    .collect();
  let incomplete_impls: Vec<_> = parent
    .keys()
    .filter(|name| shadowed != Some(name.as_ref()) && after.has_incomplete_impls(name))
    .cloned()
    .collect();
  for (name, annotation) in widened {
    parent.annotate(name, annotation);
  }
  for name in incomplete_impls {
    parent.mark_incomplete_impls(name);
  }
}

pub(super) fn is_local_assignment(head: &Calcit) -> bool {
  matches!(head, Calcit::Symbol { sym, .. } if matches!(sym.as_ref(), "set!" | "calcit.js/set!"))
    || matches!(
      head,
      Calcit::Import(import)
        if matches!(import.ns.as_ref(), calcit::CORE_NS | crate::ffi_boundary::JS_FFI_NS)
          && import.def.as_ref() == "set!"
    )
}

pub(super) fn in_case_body_verification() -> bool {
  session::with_session(|s| s.flags.in_case_body_verification.get())
}

pub(super) struct CaseBodyVerificationScope(pub(super) bool);

impl CaseBodyVerificationScope {
  pub(super) fn enter() -> Self {
    let previous = session::with_session(|s| s.flags.in_case_body_verification.replace(true));
    Self(previous)
  }
}

impl Drop for CaseBodyVerificationScope {
  fn drop(&mut self) {
    session::with_session(|s| s.flags.in_case_body_verification.set(self.0));
  }
}
