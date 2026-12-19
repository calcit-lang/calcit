//! 0.35.0 passes Map entries to `filter` / `map` callbacks as `Tuple K V`, and a
//! `map` callback returning a `[] key value` pair produces `Map K2 V2` (#2561).

use crate::in_process::{eval_snippet, format_eval_diagnostics};

fn eval(snippet: &str) -> (bool, String) {
  let outcome = eval_snippet(snippet);
  if outcome.is_ok() {
    (true, format!("{}", outcome.value.expect("eval value")))
  } else {
    (false, format_eval_diagnostics(&outcome))
  }
}

#[test]
fn map_callbacks_infer_result_keys_and_values_in_every_spelling() {
  for call in [
    "map m $ fn (pair) $ let[] (k v) pair $ [] k (+ v 1)",
    ".map m $ fn (pair) $ let[] (k v) pair $ [] k (+ v 1)",
    "&map:map m $ fn (pair) ([] (&list:nth pair 0) (+ 1 (&list:nth pair 1)))",
  ] {
    let snippet = format!("let\n    m $ &{{}} :a 1\n    out $ {call}\n  assert-type out $ Map Tag Number\n  , out\n");
    let (ok, text) = eval(&snippet);
    assert!(ok, "{call}:\n{text}");
    assert!(text.contains("({} (:a 2))"), "{call}:\n{text}");
  }
}

#[test]
fn filter_callbacks_receive_typed_entries() {
  for call in [
    "filter m $ fn (pair) $ let[] (k v) pair $ > v 1",
    ".filter m $ fn (pair) $ > (&list:nth pair 1) 1",
  ] {
    let snippet = format!("let\n    m $ &{{}} :a 1 :b 2\n    out $ {call}\n  assert-type out $ Map Tag Number\n  , out\n");
    let (ok, text) = eval(&snippet);
    assert!(ok, "{call}:\n{text}");
    assert!(text.contains("({} (:b 2))"), "{call}:\n{text}");
  }
}

#[test]
fn callbacks_declared_over_open_lists_are_rejected() {
  for (call, code) in [
    (
      "map m $ fn (pair) (fn-type $ Fn (List Dynamic) (-> $ List Dynamic)) pair",
      "E_FN_ARG_TYPE_MISMATCH",
    ),
    (
      ".filter m $ fn (pair) (fn-type $ Fn (List String) (-> Bool)) true",
      "E_FN_ARG_TYPE_MISMATCH",
    ),
    (
      "map m $ fn (pair) (fn-type $ Fn (Tuple Tag Number) (-> $ List Dynamic)) ([] (&list:nth pair 0) 2)",
      "E_FN_ARG_TYPE_MISMATCH",
    ),
  ] {
    let snippet = format!("let\n    m $ &{{}} :a 1\n  {call}\n");
    let (ok, text) = eval(&snippet);
    assert!(!ok, "{call} should be rejected:\n{text}");
    assert!(text.contains(code) && text.contains("tuple<"), "{call}:\n{text}");
  }
}
