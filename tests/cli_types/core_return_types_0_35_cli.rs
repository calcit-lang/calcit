//! 0.35.0 narrows two core return types: `&map:diff-triple` returns
//! `Tuple (Set K) (Map K W) (List (Tuple K V W))` (#2549), and the Cirru list
//! conversions return `List CirruNode` (#2556).

use std::fs;

use crate::in_process::{check_default_edn, check_snippet, eval_snippet, format_check_diagnostics, format_eval_diagnostics};

#[test]
fn whole_diff_triple_into_a_list_parameter_is_rejected() {
  let source = fs::read_to_string("tests/fixtures/core-return-types-0-35.cirru").unwrap();
  let outcome = check_default_edn(&source);
  let text = format_check_diagnostics(&outcome);
  assert!(!outcome.is_ok(), "{text}");
  // Only `count-rows triple` breaks; `&list:nth triple 0`, `count triple` and
  // `count-rows rows` (a `List CirruNode` into `List Dynamic`) still pass.
  let mismatches: Vec<&str> = text.lines().filter(|line| line.contains("E_FN_ARG_TYPE_MISMATCH")).collect();
  assert_eq!(mismatches.len(), 1, "{text}");
  assert!(mismatches[0].contains("count-rows"), "{text}");
  assert!(mismatches[0].contains("tuple<set<string>"), "{text}");
}

#[test]
fn cirru_rows_into_a_string_list_parameter_are_rejected() {
  for rows in ["rows $ .unwrap $ .to-list $ cirru-quote (a b)", "rows $ parse-cirru-list |c"] {
    let snippet =
      format!("let\n    names $ fn (xs)\n      hint-fn $ Fn (List String) (-> Number)\n      count xs\n    {rows}\n  names rows\n");
    let outcome = check_snippet(&snippet);
    let text = format_check_diagnostics(&outcome);
    assert!(!outcome.is_ok(), "{text}");
    assert!(text.contains("calcit.core/CirruNode"), "{text}");
  }
}

#[test]
fn tuple_slots_and_cirru_rows_into_dynamic_lists_still_pass() {
  let snippet = "let\n    triple $ &map:diff-triple ({} (|a 1)) ({} (|b 2))\n    any-rows $ fn (xs)\n      hint-fn $ Fn (List Dynamic) (-> Number)\n      count xs\n  [] (&list:nth triple 0) (count triple) (any-rows $ parse-cirru-list |c)\n";
  let outcome = eval_snippet(snippet);
  assert!(outcome.is_ok(), "{}", format_eval_diagnostics(&outcome));
  let rendered = format!("{}", outcome.value.expect("eval should succeed"));
  assert_eq!(rendered, "([] (#{} |a) 3 1)");
}

#[test]
fn method_spelling_of_diff_triple_returns_the_tuple_too() {
  let snippet = "let\n    rows $ fn (xs)\n      hint-fn $ Fn (List Dynamic) (-> Number)\n      count xs\n    triple $ .diff-triple ({} (|a 1)) ({} (|b 2))\n  rows triple\n";
  let outcome = check_snippet(snippet);
  let text = format_check_diagnostics(&outcome);
  assert!(!outcome.is_ok(), "{text}");
  assert!(text.contains("tuple<set<string>"), "{text}");
}
