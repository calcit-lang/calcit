//! Body `hint-fn` declarations that repeat the signature a lambda already
//! receives from its call context (#2636).

use std::collections::BTreeSet;
use std::sync::Mutex;

use super::session;
use crate::calcit::{CalcitFnTypeAnnotation, CalcitTypeAnnotation, NodeLocation};

/// One redundant `hint-fn` form, by definition and source coordinate.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RedundantHintSite {
  pub ns: String,
  pub def: String,
  pub coord: Vec<u16>,
}

static SITES: Mutex<BTreeSet<RedundantHintSite>> = Mutex::new(BTreeSet::new());

/// Run `f` without recording redundant hints (used for speculative replays
/// and self-specialized fold retries).
pub(super) fn with_suppressed<R>(f: impl FnOnce() -> R) -> R {
  struct Restore(bool);
  impl Drop for Restore {
    fn drop(&mut self) {
      session::with_session(|s| s.audit.redundant_hint_suppressed.set(self.0));
    }
  }
  let _restore = Restore(session::with_session(|s| s.audit.redundant_hint_suppressed.replace(true)));
  f()
}

pub(super) fn is_suppressed() -> bool {
  session::with_session(|s| s.audit.redundant_hint_suppressed.get())
}

/// How much of a written body hint the expected callback contract repeats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HintRepeat {
  /// Inputs and result are the same concrete types.
  Whole,
  /// Inputs are the same; the context leaves the result to a callee-owned
  /// output variable, so the hint is redundant only when the body infers the
  /// same result by itself.
  InputsWithOpenResult,
  No,
}

/// Compares a written body hint with the expected callback contract. A hint
/// with generics, bounds, an open reason, or differing features/async
/// invocation says more than (or differs from) the context.
pub(super) fn compare_with_expected(
  hint: &CalcitFnTypeAnnotation,
  expected: &CalcitFnTypeAnnotation,
  callee_owned_generics: &[std::sync::Arc<str>],
  file_ns: &str,
) -> HintRepeat {
  if !hint.generics.is_empty()
    || !hint.where_bounds.is_empty()
    || hint.open_reason.0.is_some()
    || hint.is_async_invocation() != expected.is_async_invocation()
    || hint.features != expected.features
    || hint.arg_types.len() != expected.arg_types.len()
  {
    return HintRepeat::No;
  }
  let resolve =
    |annotation: &std::sync::Arc<CalcitTypeAnnotation>| super::resolve_namespace_type_refs_for_body(annotation.clone(), file_ns);
  let same = |written: &std::sync::Arc<CalcitTypeAnnotation>, context: &std::sync::Arc<CalcitTypeAnnotation>| {
    let context = resolve(context);
    !context.contains_type_var() && resolve(written) == context
  };
  let rest_matches = match (&hint.rest_type, &expected.rest_type) {
    (None, None) => true,
    (Some(written), Some(context)) => same(written, context),
    _ => false,
  };
  if !rest_matches
    || !hint
      .arg_types
      .iter()
      .zip(expected.arg_types.iter())
      .all(|(written, context)| same(written, context))
  {
    return HintRepeat::No;
  }
  if same(&hint.return_type, &expected.return_type) {
    return HintRepeat::Whole;
  }
  match expected.return_type.as_ref() {
    CalcitTypeAnnotation::TypeVar(name) if callee_owned_generics.contains(name) && !hint.return_type.contains_type_var() => {
      HintRepeat::InputsWithOpenResult
    }
    _ => HintRepeat::No,
  }
}

/// Whether the result a body infers on its own is the written hint result.
pub(super) fn same_result(
  written: &std::sync::Arc<CalcitTypeAnnotation>,
  inferred: &std::sync::Arc<CalcitTypeAnnotation>,
  file_ns: &str,
) -> bool {
  let inferred = super::resolve_namespace_type_refs_for_body(inferred.clone(), file_ns);
  !inferred.contains_type_var()
    && !matches!(
      inferred.as_ref(),
      CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::DynFn | CalcitTypeAnnotation::Never
    )
    && super::resolve_namespace_type_refs_for_body(written.clone(), file_ns) == inferred
}

/// Records a redundant `(the (Fn ...) $ fn ...)` wrapper when its asserted `Fn`
/// signature repeats the concrete callback contract already supplied by `outer`.
pub(super) fn record_if_redundant_the_fn(
  written: &CalcitFnTypeAnnotation,
  outer_expected: Option<&super::tail_context::Expected>,
  location: Option<&NodeLocation>,
  file_ns: &str,
) {
  if is_suppressed() || !super::should_emit_project_source_lint(file_ns) {
    return;
  }
  let Some(location) = location else {
    return;
  };
  if location.ns.as_ref() != file_ns || location.coord.is_empty() {
    return;
  }
  let Some(outer) = outer_expected else {
    return;
  };
  let (expected_sig, callee_owned_generics): (std::sync::Arc<CalcitFnTypeAnnotation>, &[std::sync::Arc<str>]) =
    if let Some(callback) = outer.callback.as_ref() {
      (callback.signature.clone(), callback.callee_owned_generics.as_ref())
    } else if let Some(sig) = outer.annotation.resolve_to_nonoptional_fn() {
      (sig, &[])
    } else {
      return;
    };
  if matches!(
    compare_with_expected(written, &expected_sig, callee_owned_generics, file_ns),
    HintRepeat::Whole
  ) {
    record(location);
  }
}

/// Records a redundant hint written directly in project source.
pub(super) fn record(location: &NodeLocation) {
  if location.coord.is_empty() || is_suppressed() {
    return;
  }
  crate::disk_cache::mark_namespace_tainted(location.ns.as_ref());
  SITES.lock().expect("lock redundant hint sites").insert(RedundantHintSite {
    ns: location.ns.to_string(),
    def: location.def.to_string(),
    coord: location.coord.as_ref().clone(),
  });
}

pub(super) fn sites_len() -> usize {
  SITES.lock().expect("lock redundant hint sites").len()
}

/// Redundant hints recorded so far, in namespace, definition and coordinate order.
pub fn redundant_hint_sites() -> Vec<RedundantHintSite> {
  SITES.lock().expect("lock redundant hint sites").iter().cloned().collect()
}

pub fn clear_redundant_hint_sites() {
  SITES.lock().expect("lock redundant hint sites").clear();
}
