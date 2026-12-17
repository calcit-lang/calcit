//! `map` / `map-indexed` over a homogeneous tuple keep its length: the result
//! is a tuple of the same size whose slots carry the callback's output type
//! (F3). `zip-with` over two homogeneous tuples of the same length keeps that
//! length too. Length-changing operations such as `filter` still return a List.

use std::fs;

use crate::in_process::{assert_def_passed, check_all_defs_edn, format_check_diagnostics};

const FIXTURE: &str = "tests/fixtures/tuple-map-length.cirru";

fn check(source: &str, _label: &str) -> (bool, String) {
  let outcome = check_all_defs_edn(source);
  (outcome.is_ok(), format_check_diagnostics(&outcome))
}

fn replaced(from: &str, to: &str) -> String {
  let source = fs::read_to_string(FIXTURE).unwrap();
  assert!(source.contains(from), "fixture should contain `{from}`");
  source.replace(from, to)
}

#[test]
fn homogeneous_tuple_map_keeps_length() {
  let source = fs::read_to_string(FIXTURE).unwrap();
  let outcome = check_all_defs_edn(&source);
  assert!(outcome.is_ok(), "{}", format_check_diagnostics(&outcome));
  for def in [
    "v-scale",
    "v-scale-method",
    "v-labels",
    "v-weighted",
    "v-alias-scale",
    "v-keep-big",
    "v-add",
    "v-alias-add",
    "list-add",
    "main!",
  ] {
    assert_def_passed(&outcome, "demo.main", def);
  }
}

#[test]
fn mapped_tuple_slots_follow_the_callback() {
  // The callback returns String, so the slots are String, not Number.
  let (ok, text) = check(
    &replaced(
      "Fn (Tuple Number Number Number) (-> (Tuple String String String))",
      "Fn (Tuple Number Number Number) (-> (Tuple Number Number Number))",
    ),
    "slot",
  );
  assert!(!ok, "{text}");
  assert!(text.contains("demo.main/v-labels"), "{text}");
  assert!(text.contains("tuple<string, string, string>"), "{text}");
}

#[test]
fn mapped_tuple_keeps_the_receiver_length() {
  let (ok, text) = check(
    &replaced(
      "Fn (Tuple Number Number Number) Number (-> (Tuple Number Number Number))\n        'v-scale-method",
      "Fn (Tuple Number Number Number) Number (-> (Tuple Number Number))\n        'v-scale-method",
    ),
    "length",
  );
  assert!(!ok, "{text}");
  assert!(text.contains("demo.main/v-scale"), "{text}");
  assert!(text.contains("tuple<number, number, number>"), "{text}");
}

#[test]
fn filter_over_a_tuple_still_returns_a_list() {
  let (ok, text) = check(
    &replaced(
      "Fn (Tuple Number Number Number) (-> (List Number))",
      "Fn (Tuple Number Number Number) (-> (Tuple Number Number Number))",
    ),
    "filter",
  );
  assert!(!ok, "{text}");
  assert!(text.contains("demo.main/v-keep-big"), "{text}");
  assert!(text.contains("list<number>"), "{text}");
}

#[test]
fn zip_with_needs_two_tuples_of_the_same_length() {
  // A Tuple paired with a List has no fixed length, so the result is a List.
  let (ok, text) = check(
    &replaced(
      "defn v-add (a b) (zip-with a b &+)\n          :schema $ quote $ Fn (Tuple Number Number Number) (Tuple Number Number Number)",
      "defn v-add (a b) (zip-with a b &+)\n          :schema $ quote $ Fn (Tuple Number Number Number) (List Number)",
    ),
    "zip-list",
  );
  assert!(!ok, "{text}");
  assert!(text.contains("demo.main/v-add"), "{text}");
  assert!(text.contains("list<number>"), "{text}");

  // Tuples of different lengths also give a List.
  let (ok, text) = check(
    &replaced(
      "defn v-add (a b) (zip-with a b &+)\n          :schema $ quote $ Fn (Tuple Number Number Number) (Tuple Number Number Number)",
      "defn v-add (a b) (zip-with a b &+)\n          :schema $ quote $ Fn (Tuple Number Number Number) (Tuple Number Number)",
    ),
    "zip-len",
  );
  assert!(!ok, "{text}");
  assert!(text.contains("demo.main/v-add"), "{text}");
}

#[test]
fn zip_with_callback_inputs_follow_both_sides() {
  let (ok, text) = check(
    &replaced(
      "defn v-alias-add (a b) (zip-with a b (fn (x y) (&+ x y)))",
      "defn v-alias-add (a b) (zip-with a b (fn (x y) (&+ x (count y))))",
    ),
    "zip-input",
  );
  assert!(!ok, "{text}");
  assert!(text.contains("demo.main/v-alias-add"), "{text}");
}
