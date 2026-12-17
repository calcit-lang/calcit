//! A lambda's `[] a b` tail is checked positionally against an expected
//! `Tuple`, whether the lambda is returned directly or mapped into a
//! `List (Tuple ..)` return (#2645).

use std::fs;

use crate::in_process::{assert_def_failed, assert_def_passed, check_all_defs_edn, format_check_diagnostics};

const FIXTURE: &str = "tests/fixtures/tuple-callback-return.cirru";

#[test]
fn lambda_tails_prove_expected_tuple_returns() {
  let source = fs::read_to_string(FIXTURE).unwrap();
  let outcome = check_all_defs_edn(&source);
  assert!(outcome.is_ok(), "{}", format_check_diagnostics(&outcome));
  for def in ["direct", "lam", "q05", "q-map", "q-let"] {
    assert_def_passed(&outcome, "demo.main", def);
  }
}

#[test]
fn swapped_tuple_slots_are_still_rejected() {
  let source = fs::read_to_string(FIXTURE)
    .unwrap()
    .replace("([] (:title t) (:done t))", "([] (:done t) (:title t))")
    .replace("[] title (:done t)", "[] (:done t) title");
  let outcome = check_all_defs_edn(&source);
  let text = format_check_diagnostics(&outcome);
  assert!(!outcome.is_ok(), "{text}");
  for def in ["direct", "lam", "q05", "q-map", "q-let"] {
    assert_def_failed(&outcome, "demo.main", def);
  }
  assert!(text.contains("list<tuple<bool, string>>"), "{text}");
}
