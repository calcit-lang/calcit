//! Migration diagnostics, nominal enum contract checks, Option-erasure tracking,
//! and `defimpl`/`deftrait` context resolution during preprocessing.

mod defimpl_context;
mod legacy_syntax;
mod nominal_enum;
mod option_erasure;

use super::*;

pub(super) use defimpl_context::{
  DefimplContextScope, DefimplMethodContext, macro_name_is_external_object, reject_legacy_defimpl_name,
  reject_legacy_trait_method_tag_syntax, resolve_defimpl_method_context, trait_definition_is_external_object,
  warn_on_method_name_conflict,
};
pub(super) use legacy_syntax::{
  ProcCallSite, extract_hint_fn_legacy_clause_name, note_legacy_fn_migration, note_legacy_migration_core_call,
  note_legacy_proc_migration, note_percent_struct_literal, note_removed_user_variadic_defn, reject_cond_without_default,
};
pub(super) use nominal_enum::{
  canonical_absence_operation_name, check_if_condition_is_bool, nominal_enum_expression_name, option_check_location,
  reject_strict_nominal_enum_stringification, warn_on_direct_option_helper_call, warn_on_nominal_enum_legacy_absence_use_at,
};
#[cfg(test)]
pub(super) use nominal_enum::{warn_on_nominal_enum_legacy_absence_use, warn_on_nominal_enum_truthiness};
pub(super) use option_erasure::{warn_on_option_erased_to_nil, warn_on_option_none_branch_erased_to_nil};

pub(super) fn is_core_or_replay_ns(ns: &str) -> bool {
  calcit::is_bundled_core_ns(ns) || ns == "calcit.core-test-replay"
}

pub(super) fn same_form(a: &Calcit, b: &Calcit) -> bool {
  match (a, b) {
    (Calcit::List(x), Calcit::List(y)) => Arc::ptr_eq(x, y) || x == y,
    _ => a == b,
  }
}

fn is_user_location_in_ns(location: &NodeLocation, file_ns: &str) -> bool {
  location.ns.as_ref() == file_ns && location.def.as_ref() != GENERATED_DEF
}

fn project_advisory_location(file_ns: &str, location: Option<NodeLocation>) -> Option<NodeLocation> {
  if session::with_session(|s| s.flags.in_let_lambda_recheck.get())
    || in_case_body_verification()
    || is_core_or_replay_ns(file_ns)
    || !should_emit_project_source_lint(file_ns)
  {
    return None;
  }
  location.filter(|loc| is_user_location_in_ns(loc, file_ns))
}

fn push_coded_advisory(message: String, location: NodeLocation, code: &str) {
  push_advisory(LocatedWarning::new_with_detail(message, location, Some(code.to_owned()), None));
}
