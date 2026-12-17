//! An empty `([])` / `({})` / `(#{})` fold seed takes its element types from
//! what the callback adds, so a declared `Set String` result is proven
//! without `assert-type` on the seed (#2646).

use std::fs;

use crate::in_process::{assert_def_failed, assert_def_passed, check_all_defs_edn, format_check_diagnostics};

const FIXTURE: &str = "tests/fixtures/empty-accumulator.cirru";

#[test]
fn empty_seeds_take_the_callback_element_types() {
  let source = fs::read_to_string(FIXTURE).unwrap();
  let outcome = check_all_defs_edn(&source);
  assert!(outcome.is_ok(), "{}", format_check_diagnostics(&outcome));
  for def in ["q10", "q-list", "q-map", "q-prefix", "q-let"] {
    assert_def_passed(&outcome, "demo.main", def);
  }
}

#[test]
fn a_widened_seed_still_meets_the_declared_result() {
  let source = fs::read_to_string(FIXTURE)
    .unwrap()
    .replace("(include acc $ :title t)", "(include acc $ :done t)");
  let outcome = check_all_defs_edn(&source);
  let text = format_check_diagnostics(&outcome);
  assert!(!outcome.is_ok(), "{text}");
  assert_def_failed(&outcome, "demo.main", "q10");
  assert!(
    text.contains("declares return type `set<string>`, but body returns `set<bool>`"),
    "{text}"
  );
}
